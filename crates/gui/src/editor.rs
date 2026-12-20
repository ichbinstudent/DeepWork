//! Create / edit a block.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::lists;
use deepwork_core::model::{
    AppMode, BlockConfig, COLORS, LockKind, MAX_COOLDOWN_MINUTES, MAX_PROTECT_SECONDS,
    MAX_RANDOM_LENGTH, MIN_COOLDOWN_MINUTES, MIN_RANDOM_LENGTH, WebsiteMode, weakening_reasons,
};
use deepwork_core::protocol::{BlockStatus, ErrorCode, ExitCooldownAction, UnlockScope};
use deepwork_core::{describe_schedule, format_time};
use gtk::{gdk, gio, glib};

use crate::a11y;
use crate::apps::{self, AppEntry};
use crate::dialogs;
use crate::util::{
    AsyncFocusGuard, FormError, FormStatus, decorative_icon, dot, has_focus_within, icon_button,
    icon_button_labeled, list_summary, pill, rebuild_listbox, set_control_name, set_row_key,
    text_button,
};
use crate::widgets::schedule::ScheduleGrid;
use crate::window::{ConfirmDiscardFn, Ctx, DiscardAction, EditorReturnTarget};

mod blocking_rules;
mod draft;

#[cfg(test)]
pub(crate) use blocking_rules::format_import_summary;
use blocking_rules::{
    build_app_group, build_website_group, commit_pending_app, commit_pending_exception,
    commit_pending_site, render_apps,
};
use draft::{BlockDraft, RangeLockState, per_day_schedule_ranges};

const FULL_DAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

fn format_hm(min: u32) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

fn schedule_subtitle(ranges: &[[u32; 2]], schedule_locked: bool) -> String {
    if schedule_locked {
        format!(
            "{} · locked until the block is off",
            describe_schedule(ranges)
        )
    } else {
        describe_schedule(ranges)
    }
}

fn render_schedule_ranges(
    ed: &Rc<Editor>,
    grid: &ScheduleGrid,
    sub: &adw::SwitchRow,
    list: &gtk::ListBox,
    add_range_btn: &gtk::Button,
) {
    let ranges = {
        let draft = ed.draft.borrow();
        per_day_schedule_ranges(&draft.config.schedule)
    };
    rebuild_listbox(list, &[add_range_btn.upcast_ref()], |list| {
        for (day_idx, start_min, end_min) in &ranges {
            let day_idx = *day_idx;
            let start_min = *start_min;
            let end_min = *end_min;
            let weekly_range = [
                day_idx as u32 * 1440 + start_min,
                day_idx as u32 * 1440 + end_min,
            ];
            let time_str = format!("{}–{}", format_hm(start_min), format_hm(end_min));
            let row = adw::ActionRow::builder()
                .title(FULL_DAY_NAMES[day_idx])
                .subtitle(&time_str)
                .build();
            set_row_key(&row, &format!("{day_idx}:{start_min}-{end_min}"));
            let lock_state = ed.draft.borrow().range_lock_state(weekly_range);
            if lock_state != RangeLockState::Unlocked {
                row.add_suffix(&pill("Locked", "locked"));
            }
            let tooltip = match lock_state {
                RangeLockState::Locked => "Locked ranges can't be removed",
                RangeLockState::PartiallyLocked => "Remove unlocked time from range",
                RangeLockState::Unlocked => "Remove time range",
            };
            let rm = icon_button("user-trash-symbolic", tooltip);
            set_control_name(&rm, "remove");
            let rm_label = format!("Remove {} {time_str}", FULL_DAY_NAMES[day_idx]);
            rm.update_property(&[gtk::accessible::Property::Label(&rm_label)]);
            rm.set_sensitive(lock_state != RangeLockState::Locked);
            let (ed2, grid2, sub2, list2, add_btn2) = (
                ed.clone(),
                grid.clone(),
                sub.clone(),
                list.clone(),
                add_range_btn.clone(),
            );
            rm.connect_clicked(move |_| {
                let (merged, sched_locked) = {
                    let mut draft = ed2.draft.borrow_mut();
                    let m = draft.remove_schedule_range(weekly_range);
                    (m, draft.schedule_locked())
                };
                grid2.set_ranges(&merged);
                sub2.set_subtitle(&schedule_subtitle(&merged, sched_locked));
                render_schedule_ranges(&ed2, &grid2, &sub2, &list2, &add_btn2);
            });
            row.add_suffix(&rm);
            list.append(&row);
        }
    });
}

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
}

struct PreservedDraft {
    config: BlockConfig,
    add_site: String,
    add_exception: String,
    add_app: String,
    password: String,
}

/// Returns true when saving should prompt for Hardcore confirmation.
pub(crate) fn needs_hardcore_confirm(lock: LockKind, original_lock: LockKind) -> bool {
    lock == LockKind::Hardcore && original_lock != LockKind::Hardcore
}

/// Hardcore takes administrator rights away, so make sure that's wanted before saving.
fn confirm_hardcore(ed: &Rc<Editor>, on_confirm: impl FnOnce() + 'static) {
    let name = ed.draft.borrow().config.name.clone();
    let mut body = format!(
        "While “{name}” runs, nobody on this computer gets administrator rights:\n\n\
         • sudo, su, pkexec and run0 are refused, and admin passwords stop working\n\
         • software can't be installed, updated or removed\n\
         • the clock can't be changed\n\
         • VPN apps, Tor and web proxies are blocked\n\n\
         There is no way to end it early, not even by restarting. If something needs \
         administrator rights, it has to wait until the block is over."
    );
    let groups = crate::util::root_equivalent_groups();
    if !groups.is_empty() {
        body.push_str(&format!(
            "\n\nYou're in the {} group, which can still get administrator rights. Leave it \
             if you want no way around the block.",
            groups.join(" and ")
        ));
    }
    let d = adw::AlertDialog::new(Some("Use hardcore mode?"), Some(&body));
    d.add_response("cancel", "Cancel");
    d.add_response("hardcore", "Use Hardcore");
    d.set_response_appearance("hardcore", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let on_confirm = Cell::new(Some(on_confirm));
    d.connect_response(None, move |_, r| {
        if r == "hardcore"
            && let Some(confirm) = on_confirm.take()
        {
            confirm();
        }
    });
    d.present(Some(&ed.ctx.window));
}

fn list_app_names_for(
    l: &lists::FilterList,
    os: lists::TargetOs,
    installed: &[AppEntry],
) -> Vec<String> {
    l.apps_for(os)
        .map(|a| apps::describe_list_app(a, installed))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn render_lists(ed: &Rc<Editor>) {
    let ids = ed.draft.borrow().config.lists.clone();
    ed.lists_group.set_title(&if ids.is_empty() {
        "Filter lists".to_string()
    } else {
        format!("Filter lists ({})", ids.len())
    });
    rebuild_listbox(&ed.lists, &[ed.add_lists.upcast_ref()], |lists_box| {
        for id in &ids {
            let Some(l) = lists::get(id) else { continue };
            let row = adw::ExpanderRow::builder()
                .title(glib::markup_escape_text(l.name).as_str())
                .subtitle(list_summary(l))
                .build();
            set_row_key(&row, id);
            row.add_prefix(&decorative_icon(l.icon));
            let rm = icon_button_labeled(
                "user-trash-symbolic",
                "Remove list",
                &format!("Remove filter list {}", l.name),
            );
            set_control_name(&rm, "remove");
            rm.set_sensitive(
                !ed.draft.borrow().locked || !ed.draft.borrow().original.lists.contains(id),
            );
            let (ed2, id2) = (ed.clone(), id.clone());
            rm.connect_clicked(move |_| {
                ed2.draft.borrow_mut().config.lists.retain(|x| *x != id2);
                render_lists(&ed2);
            });
            row.add_suffix(&rm);
            if !l.websites.is_empty() {
                let r = adw::ActionRow::builder()
                    .title("Websites")
                    .subtitle(l.websites.join(", "))
                    .subtitle_selectable(true)
                    .build();
                row.add_row(&r);
            }
            let names = list_app_names_for(l, lists::TargetOs::current(), &ed.installed.borrow());
            if !names.is_empty() {
                let r = adw::ActionRow::builder()
                    .title("Applications")
                    .subtitle(glib::markup_escape_text(&names.join(", ")).as_str())
                    .subtitle_selectable(true)
                    .build();
                row.add_row(&r);
            }
            lists_box.append(&row);
        }
    });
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

fn end_of_day(date: &glib::DateTime) -> f64 {
    glib::DateTime::from_local(date.year(), date.month(), date.day_of_month(), 23, 59, 59.0)
        .map(|d| d.to_unix() as f64)
        .unwrap_or(0.0)
}

fn validate_protect_date(ts: f64, now: f64, lock: LockKind) -> Result<(), &'static str> {
    if ts <= now {
        return Err("Pick a date in the future");
    }
    if ts > now + MAX_PROTECT_SECONDS {
        return Err("Protection date can be at most 90 days from now");
    }
    if lock == LockKind::None {
        return Err("Choose a lock type first");
    }
    Ok(())
}

fn initial_protect_date(protect_until: f64, now: f64) -> Option<glib::DateTime> {
    if protect_until > now {
        glib::DateTime::from_unix_local(protect_until as i64).ok()
    } else {
        glib::DateTime::now_local()
            .ok()
            .and_then(|d| d.add_days(1).ok())
    }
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

    // ------------------------------------------------------------- filter lists
    let add_lists = ed.add_lists.clone();
    add_lists.add_css_class("flat");
    {
        let ed = ed.clone();
        add_lists.connect_clicked(move |_| {
            let fixed = if ed.draft.borrow().locked {
                ed.draft.borrow().original.lists.clone()
            } else {
                vec![]
            };
            let ed2 = ed.clone();
            dialogs::choose_lists(
                &ed.ctx,
                ed.draft.borrow().config.lists.clone(),
                fixed,
                move |chosen| {
                    ed2.draft.borrow_mut().config.lists = chosen;
                    render_lists(&ed2);
                },
            );
        });
    }
    ed.lists_group.set_header_suffix(Some(&add_lists));
    ed.lists.set_placeholder(Some(
        &gtk::Label::builder()
            .label("Add ready-made lists like social media, chat apps or games.")
            .wrap(true)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["muted-text"])
            .build(),
    ));
    ed.lists.set_margin_top(0);
    ed.lists_group.add(&ed.lists);
    prefs.add(&ed.lists_group);

    build_website_group(&ed, &caps);
    prefs.add(&ed.sites_group);
    prefs.add(&ed.exceptions_group);
    build_app_group(&ed, &caps);
    prefs.add(&ed.apps_group);

    // ------------------------------------------------------------- schedule
    let sched_group = group(
        "Schedule",
        "Turn the block on automatically. Drag, click, or use arrow keys and Space on the grid, \
         or add time ranges below.",
    );
    let sched_switch = adw::SwitchRow::builder()
        .title("Block on a schedule")
        .subtitle(schedule_subtitle(
            &cfg.schedule,
            locked && original.schedule_enabled,
        ))
        .active(cfg.schedule_enabled)
        .build();
    sched_group.add(&sched_switch);
    // Point out that an unlocked schedule can be switched off mid-block.
    let sched_hint = adw::ActionRow::builder()
        .title("Can be switched off at any time")
        .subtitle(
            "Without a lock, this schedule can be turned off even while it's blocking. Choose a \
             lock below to keep it on until each scheduled time is over.",
        )
        .build();
    sched_hint.add_prefix(&decorative_icon("dialog-information-symbolic"));
    sched_hint.set_visible(cfg.schedule_enabled && cfg.lock == LockKind::None);
    sched_group.add(&sched_hint);
    if locked && original.schedule_enabled {
        // The daemon refuses turning a locked schedule off, so don't offer it.
        sched_switch.set_sensitive(false);
    }
    let grid = ScheduleGrid::new();
    grid.set_ranges(&cfg.schedule);
    if locked && original.schedule_enabled {
        grid.set_fixed(&original.schedule);
    }
    let grid_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .build();
    grid_card.add_css_class("schedule-card");
    grid_card.append(&grid.widget);
    let preset_row = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .align(0.5)
        .build();
    let day = |d: u32, a: u32, b: u32| [d * 1440 + a, d * 1440 + b];
    let schedule_presets: Vec<(&str, Vec<[u32; 2]>)> = vec![
        ("Workdays 9–5", (0..5).map(|d| day(d, 540, 1020)).collect()),
        ("Evenings", (0..7).map(|d| day(d, 1200, 1440)).collect()),
        ("Mornings", (0..7).map(|d| day(d, 360, 720)).collect()),
        ("Clear", vec![]),
    ];

    let ranges_list = boxed_list();
    ranges_list.set_placeholder(Some(
        &gtk::Label::builder()
            .label("No scheduled times yet. Add a range above or select slots in the grid.")
            .wrap(true)
            .margin_top(14)
            .margin_bottom(14)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["muted-text"])
            .build(),
    ));

    let add_range_btn = gtk::Button::builder()
        .label("Add range")
        .valign(gtk::Align::Center)
        .build();
    add_range_btn.add_css_class("suggested-action");

    let render_ranges: Rc<dyn Fn()> = {
        let (ed, grid, sub, list, add_btn) = (
            ed.clone(),
            grid.clone(),
            sched_switch.clone(),
            ranges_list.clone(),
            add_range_btn.clone(),
        );
        Rc::new(move || render_schedule_ranges(&ed, &grid, &sub, &list, &add_btn))
    };

    {
        let ed = ed.clone();
        let grid_sync = grid.clone();
        let sub = sched_switch.clone();
        let render = render_ranges.clone();
        grid.connect_changed(move |ranges| {
            let (merged, sched_locked) = {
                let mut draft = ed.draft.borrow_mut();
                let m = draft.set_schedule(ranges.clone());
                (m, draft.schedule_locked())
            };
            if merged != ranges {
                grid_sync.set_ranges(&merged);
            }
            sub.set_subtitle(&schedule_subtitle(&merged, sched_locked));
            render();
        });
    }
    for (label, ranges) in schedule_presets {
        let b = gtk::Button::builder().label(label).build();
        b.add_css_class("flat");
        let (ed, grid, sub, render) = (
            ed.clone(),
            grid.clone(),
            sched_switch.clone(),
            render_ranges.clone(),
        );
        b.connect_clicked(move |_| {
            if label == "Clear" {
                let (has_removable, sched_locked) = {
                    let draft = ed.draft.borrow();
                    (
                        draft.has_removable_schedule_ranges(),
                        draft.schedule_locked(),
                    )
                };
                if !has_removable {
                    return;
                }
                let (heading, body) = if sched_locked {
                    (
                        "Clear added schedule times?",
                        "This will remove all unlocked time ranges from this schedule. Locked \
                         times will stay in place.",
                    )
                } else {
                    (
                        "Clear schedule?",
                        "This will remove all scheduled times from this block.",
                    )
                };
                let d = adw::AlertDialog::new(Some(heading), Some(body));
                d.add_response("cancel", "Cancel");
                d.add_response("clear", "Clear");
                d.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
                d.set_default_response(Some("cancel"));
                d.set_close_response("cancel");
                let (ed2, grid2, sub2, render2) =
                    (ed.clone(), grid.clone(), sub.clone(), render.clone());
                d.connect_response(None, move |_, r| {
                    if r == "clear" {
                        let (merged, sched_locked) = {
                            let mut draft = ed2.draft.borrow_mut();
                            let m = draft.set_schedule(vec![]);
                            (m, draft.schedule_locked())
                        };
                        grid2.set_ranges(&merged);
                        sub2.set_subtitle(&schedule_subtitle(&merged, sched_locked));
                        render2();
                    }
                });
                d.present(Some(&ed.ctx.window));
                return;
            }
            let mut merged = ed.draft.borrow().config.schedule.clone();
            merged.extend(ranges.iter().copied());
            let (merged, sched_locked) = {
                let mut draft = ed.draft.borrow_mut();
                let m = draft.set_schedule(merged);
                (m, draft.schedule_locked())
            };
            grid.set_ranges(&merged);
            sub.set_subtitle(&schedule_subtitle(&merged, sched_locked));
            render();
        });
        preset_row.append(&b);
    }
    grid_card.append(&preset_row);
    sched_group.add(&grid_card);

    // Native keyboard- and single-pointer-accessible time-range builder.
    let range_builder = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .build();
    range_builder.add_css_class("schedule-range-builder");

    let schedule_error = FormError::unbound();

    let day_box = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    a11y::set_label(day_box.upcast_ref::<gtk::Widget>(), "Days of week");
    let mut day_buttons = Vec::with_capacity(7);
    for (idx, short_name) in deepwork_core::DAY_NAMES.iter().enumerate() {
        let btn = gtk::ToggleButton::builder()
            .label(*short_name)
            .tooltip_text(FULL_DAY_NAMES[idx])
            .active(idx < 5)
            .build();
        btn.add_css_class("schedule-day-btn");
        btn.update_property(&[gtk::accessible::Property::Label(FULL_DAY_NAMES[idx])]);
        let err = schedule_error.clone();
        btn.connect_toggled(move |_| err.clear());
        day_box.append(&btn);
        day_buttons.push(btn);
    }
    range_builder.append(&day_box);

    let start_labels: Vec<String> = (0..48).map(|i| format_hm(i * 30)).collect();
    let start_strs: Vec<&str> = start_labels.iter().map(String::as_str).collect();
    let start_dd = gtk::DropDown::from_strings(&start_strs);
    start_dd.set_selected(18); // 09:00
    {
        let err = schedule_error.clone();
        start_dd.connect_selected_notify(move |_| err.clear());
    }

    let end_labels: Vec<String> = (1..=48).map(|i| format_hm(i * 30)).collect();
    let end_strs: Vec<&str> = end_labels.iter().map(String::as_str).collect();
    let end_dd = gtk::DropDown::from_strings(&end_strs);
    end_dd.set_selected(33); // 17:00
    {
        let err = schedule_error.clone();
        end_dd.connect_selected_notify(move |_| err.clear());
    }

    {
        let ed = ed.clone();
        let grid = grid.clone();
        let sub = sched_switch.clone();
        let render = render_ranges.clone();
        let day_box = day_box.clone();
        let start_dd = start_dd.clone();
        let end_dd = end_dd.clone();
        let schedule_error = schedule_error.clone();
        add_range_btn.connect_clicked(move |_| {
            let selected_days: Vec<usize> = day_buttons
                .iter()
                .enumerate()
                .filter_map(|(i, b)| b.is_active().then_some(i))
                .collect();
            let start_min = start_dd.selected() * 30;
            let end_min = (end_dd.selected() + 1) * 30;
            let res = {
                let mut draft = ed.draft.borrow_mut();
                draft
                    .add_schedule_ranges(&selected_days, start_min, end_min)
                    .map(|m| (m, draft.schedule_locked()))
            };
            match res {
                Ok((merged, sched_locked)) => {
                    schedule_error.clear();
                    grid.set_ranges(&merged);
                    sub.set_subtitle(&schedule_subtitle(&merged, sched_locked));
                    render();
                }
                Err(msg) => {
                    if selected_days.is_empty() {
                        schedule_error.set_for(&day_box, &msg);
                    } else {
                        schedule_error.set_for(&end_dd, &msg);
                    }
                }
            }
        });
    }

    let time_row = adw::WrapBox::builder()
        .child_spacing(8)
        .line_spacing(8)
        .build();
    let from_lbl = gtk::Label::builder()
        .label("Start time")
        .valign(gtk::Align::Center)
        .build();
    let to_lbl = gtk::Label::builder()
        .label("End time")
        .valign(gtk::Align::Center)
        .build();
    a11y::set_labelled_by(&start_dd, &[from_lbl.upcast_ref()]);
    a11y::set_labelled_by(&end_dd, &[to_lbl.upcast_ref()]);
    let start_pair = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    start_pair.append(&from_lbl);
    start_pair.append(&start_dd);
    let end_pair = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    end_pair.append(&to_lbl);
    end_pair.append(&end_dd);
    time_row.append(&start_pair);
    time_row.append(&end_pair);
    time_row.append(&add_range_btn);
    range_builder.append(&time_row);
    range_builder.append(schedule_error.widget());

    sched_group.add(&range_builder);
    sched_group.add(&ranges_list);
    render_ranges();

    {
        let ed = ed.clone();
        let card = grid_card.clone();
        let builder = range_builder.clone();
        let list = ranges_list.clone();
        let schedule_error = schedule_error.clone();
        card.set_sensitive(cfg.schedule_enabled);
        builder.set_sensitive(cfg.schedule_enabled);
        list.set_sensitive(cfg.schedule_enabled);
        let hint = sched_hint.clone();
        sched_switch.connect_active_notify(move |s| {
            let active = s.is_active();
            ed.draft.borrow_mut().config.schedule_enabled = active;
            card.set_sensitive(active);
            builder.set_sensitive(active);
            list.set_sensitive(active);
            if !active {
                schedule_error.clear();
            }
            hint.set_visible(active && ed.draft.borrow().config.lock == LockKind::None);
        });
    }
    prefs.add(&sched_group);

    // ------------------------------------------------------------- lock
    let lock_group = group(
        "Lock",
        "Make it hard to give up early. While the block is on, in a session or during its \
         scheduled times, a locked block can't be stopped, deleted or weakened, and its \
         schedule can't be turned off. Once it's off, you can change anything.",
    );
    // Only the locks this OS supports (plus the block's current one).
    let kinds: Rc<Vec<LockKind>> = Rc::new(
        LockKind::ALL
            .into_iter()
            .filter(|k| caps.supports_lock(*k) || *k == cfg.lock)
            .collect(),
    );
    let model = gtk::StringList::new(&kinds.iter().map(|l| l.label()).collect::<Vec<_>>());
    let lock_row = adw::ComboRow::builder()
        .title("Lock type")
        .model(&model)
        .build();
    lock_row.set_selected(kinds.iter().position(|l| *l == cfg.lock).unwrap_or(0) as u32);
    lock_row.set_subtitle(cfg.lock.description());
    let random_len =
        adw::SpinRow::with_range(MIN_RANDOM_LENGTH as f64, MAX_RANDOM_LENGTH as f64, 8.0);
    random_len.set_title("Characters to type");
    random_len.set_subtitle("Longer is harder to get through on a whim");
    random_len.set_value(cfg.random_length as f64);
    let cooldown_mins = adw::SpinRow::with_range(
        MIN_COOLDOWN_MINUTES as f64,
        MAX_COOLDOWN_MINUTES as f64,
        5.0,
    );
    cooldown_mins.set_title("Cooldown delay (minutes)");
    cooldown_mins.set_subtitle("Wait time required before unlocking early");
    cooldown_mins.set_value(cfg.cooldown_minutes as f64);
    let password = ed.password.clone();
    let password_error = FormError::new(&password);
    password_error.clear_on_changed(&password);
    let sync_lock_rows = {
        let (random_len, cooldown_mins, password, password_error) = (
            random_len.clone(),
            cooldown_mins.clone(),
            password.clone(),
            password_error.clone(),
        );
        move |k: LockKind| {
            random_len.set_visible(k == LockKind::Random);
            cooldown_mins.set_visible(k == LockKind::Cooldown);
            password.set_visible(k == LockKind::Password);
            if k != LockKind::Password {
                password_error.clear();
            }
        }
    };
    let hardcore_row = adw::ActionRow::builder()
        .title("Hardcore mode")
        .subtitle(
            "While the block runs, nobody on this computer gets administrator rights: no sudo, \
             su, pkexec or admin passwords, no installing software and no changing the clock. \
             VPN apps, Tor and web proxies are blocked, and encrypted DNS blocking and HTTPS \
             filtering are always on. Restarting doesn't end it. At most 7 days in a row, \
             counting every hardcore block.",
        )
        .build();
    hardcore_row.add_prefix(&decorative_icon("dialog-warning-symbolic"));
    hardcore_row.add_css_class("warning");
    let sync_lock_rows = {
        let hardcore_row = hardcore_row.clone();
        move |k: LockKind| {
            sync_lock_rows(k);
            hardcore_row.set_visible(k == LockKind::Hardcore);
        }
    };
    sync_lock_rows(cfg.lock);
    // protect until a date
    let protect_row = adw::ActionRow::builder()
        .title("Protect settings until")
        .build();
    let set_protect_subtitle = {
        let (row, ed) = (protect_row.clone(), ed.clone());
        move |ts: f64| {
            let lock = ed.draft.borrow().config.lock;
            let how = match lock {
                LockKind::Random => "Typing the random text lifts it early.",
                LockKind::Password => "The password lifts it early.",
                LockKind::Cooldown => "Waiting out the cooldown lifts it early.",
                LockKind::Restart => "Restarting the computer lifts it early.",
                LockKind::Strict | LockKind::Hardcore | LockKind::None => "Nothing lifts it early.",
            };
            row.set_subtitle(&if lock == LockKind::None {
                "Choose a lock type above to use this".to_string()
            } else if ts > deepwork_core::now() {
                format!(
                    "{}: no stopping, deleting or weakening, even while it's off. {how}",
                    format_time(ts)
                )
            } else {
                format!("Off. {how}")
            });
        }
    };
    set_protect_subtitle(cfg.protect_until);
    let cal = gtk::Calendar::new();
    a11y::set_label(&cal, "Protect until date");
    let protect_error = FormError::new(&cal);
    let cal_status = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "muted-text"])
        .build();
    let clear = text_button("Turn Off", &["flat"]);
    clear.set_sensitive(!locked);
    clear.set_hexpand(true);
    clear.set_halign(gtk::Align::Start);
    let apply = text_button("Apply", &["suggested-action"]);
    apply.set_halign(gtk::Align::End);
    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .build();
    actions.append(&clear);
    actions.append(&apply);
    let pop_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    pop_box.append(&cal);
    pop_box.append(&cal_status);
    pop_box.append(protect_error.widget());
    pop_box.append(&actions);
    let pop = gtk::Popover::builder().child(&pop_box).build();
    pop.set_default_widget(Some(&apply));
    {
        let protect_error = protect_error.clone();
        pop.connect_closed(move |_| protect_error.clear());
    }
    let date_btn = gtk::MenuButton::builder()
        .icon_name("x-office-calendar-symbolic")
        .tooltip_text("Choose protect-until date")
        .popover(&pop)
        .valign(gtk::Align::Center)
        .build();
    a11y::set_label(&date_btn, "Choose protect-until date");
    date_btn.add_css_class("flat");
    date_btn.set_sensitive(cfg.lock != LockKind::None);
    protect_row.add_suffix(&date_btn);
    let sync_calendar_status = {
        let (ed, cal, cal_status, protect_error, apply) = (
            ed.clone(),
            cal.clone(),
            cal_status.clone(),
            protect_error.clone(),
            apply.clone(),
        );
        move || {
            let ts = end_of_day(&cal.date());
            let lock = ed.draft.borrow().config.lock;
            match validate_protect_date(ts, deepwork_core::now(), lock) {
                Ok(()) => {
                    protect_error.clear();
                    cal_status.set_label(&format!("Protect until {}", format_time(ts)));
                    cal_status.set_visible(true);
                    apply.set_sensitive(true);
                }
                Err(msg) => {
                    cal_status.set_visible(false);
                    if !protect_error.is_showing(msg) {
                        protect_error.set(msg);
                    }
                    apply.set_sensitive(false);
                }
            }
        }
    };
    let commit_protect_date = {
        let (ed, cal, set_sub, pop, protect_error, sync_status) = (
            ed.clone(),
            cal.clone(),
            set_protect_subtitle.clone(),
            pop.clone(),
            protect_error.clone(),
            sync_calendar_status.clone(),
        );
        move || {
            let ts = end_of_day(&cal.date());
            let lock = ed.draft.borrow().config.lock;
            if validate_protect_date(ts, deepwork_core::now(), lock).is_err() {
                sync_status();
                return;
            }
            protect_error.clear();
            ed.draft.borrow_mut().config.protect_until = ts;
            set_sub(ts);
            pop.popdown();
        }
    };
    {
        let sync_status = sync_calendar_status.clone();
        cal.connect_day_selected(move |_| sync_status());
    }
    {
        let sync_status = sync_calendar_status.clone();
        cal.connect_prev_month(move |_| sync_status());
    }
    {
        let sync_status = sync_calendar_status.clone();
        cal.connect_next_month(move |_| sync_status());
    }
    {
        let sync_status = sync_calendar_status.clone();
        cal.connect_prev_year(move |_| sync_status());
    }
    {
        let sync_status = sync_calendar_status.clone();
        cal.connect_next_year(move |_| sync_status());
    }
    {
        let commit = commit_protect_date.clone();
        apply.connect_clicked(move |_| commit());
    }
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let commit = commit_protect_date.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            let blocked_mods = gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK;
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                && !mods.intersects(blocked_mods)
            {
                commit();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        cal.add_controller(key_ctrl);
    }
    {
        let (ed, cal, sync_status) = (ed.clone(), cal.clone(), sync_calendar_status.clone());
        pop.connect_show(move |_| {
            let ts = ed.draft.borrow().config.protect_until;
            if let Some(dt) = initial_protect_date(ts, deepwork_core::now()) {
                cal.select_day(&dt);
            }
            sync_status();
            cal.grab_focus();
        });
    }
    {
        let (ed, set_sub, protect_error) = (
            ed.clone(),
            set_protect_subtitle.clone(),
            protect_error.clone(),
        );
        clear.connect_clicked(move |_| {
            protect_error.clear();
            ed.draft.borrow_mut().config.protect_until = 0.0;
            set_sub(0.0);
            pop.popdown();
        });
    }
    {
        let ed = ed.clone();
        let hint = sched_hint.clone();
        let hardcore_row = hardcore_row.clone();
        let (date_btn, protect_sub) = (date_btn.clone(), set_protect_subtitle.clone());
        let kinds = kinds.clone();
        lock_row.connect_selected_notify(move |row| {
            let k = kinds[row.selected() as usize];
            let was_hardcore = hardcore_row.is_visible();
            row.set_subtitle(k.description());
            ed.draft.borrow_mut().config.lock = k;
            sync_lock_rows(k);
            if !was_hardcore && k == LockKind::Hardcore {
                let subtitle = hardcore_row.subtitle().unwrap_or_default();
                ed.ctx.announce(
                    &format!("{}. {subtitle}", hardcore_row.title()),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
            hint.set_visible(ed.draft.borrow().config.schedule_enabled && k == LockKind::None);
            // A protection date follows the lock type, so it needs one.
            if k == LockKind::None {
                ed.draft.borrow_mut().config.protect_until = 0.0;
            }
            date_btn.set_sensitive(k != LockKind::None);
            let ts = ed.draft.borrow().config.protect_until;
            protect_sub(ts);
        });
    }
    {
        let ed = ed.clone();
        random_len.connect_value_notify(move |r| {
            ed.draft.borrow_mut().config.random_length = r.value() as u32
        });
    }
    {
        let ed = ed.clone();
        cooldown_mins.connect_value_notify(move |r| {
            ed.draft.borrow_mut().config.cooldown_minutes = r.value() as u32
        });
    }
    if locked {
        // Mirror the daemon's rules so the form only offers allowed changes.
        lock_row.set_sensitive(false);
        password.set_sensitive(false);
        random_len
            .adjustment()
            .set_lower((original.random_length as f64).max(MIN_RANDOM_LENGTH as f64));
        cooldown_mins
            .adjustment()
            .set_lower(original.cooldown_minutes as f64);
    }
    lock_group.add(&lock_row);
    lock_group.add(&hardcore_row);
    lock_group.add(&random_len);
    lock_group.add(&cooldown_mins);
    lock_group.add(&password);
    lock_group.add(&password_error.list_row());
    lock_group.add(&protect_row);
    prefs.add(&lock_group);

    // ------------------------------------------------------------- breaks
    let breaks = group("Breaks", "");
    let allowance = adw::SpinRow::with_range(0.0, 240.0, 5.0);
    allowance.set_title("Daily break allowance");
    allowance.set_subtitle("Minutes per day you may pause this block, even when it's locked");
    allowance.set_value(cfg.allowance_minutes as f64);
    {
        let ed = ed.clone();
        allowance.connect_value_notify(move |r| {
            ed.draft.borrow_mut().config.allowance_minutes = r.value() as u32
        });
    }
    breaks.add(&allowance);
    let pomo = adw::ExpanderRow::builder()
        .title("Pomodoro breaks")
        .subtitle("Unblock everything for a short break at regular intervals")
        .show_enable_switch(true)
        .enable_expansion(cfg.break_every > 0 && cfg.break_length > 0)
        .build();
    let every = adw::SpinRow::with_range(5.0, 240.0, 5.0);
    every.set_title("Focus for (minutes)");
    every.set_value(if cfg.break_every > 0 {
        cfg.break_every
    } else {
        25
    } as f64);
    let length = adw::SpinRow::with_range(1.0, 60.0, 1.0);
    length.set_title("Then take a break of (minutes)");
    length.set_value(if cfg.break_length > 0 {
        cfg.break_length
    } else {
        5
    } as f64);
    pomo.add_row(&every);
    pomo.add_row(&length);
    let sync_pomo = {
        let (ed, pomo, every, length) = (ed.clone(), pomo.clone(), every.clone(), length.clone());
        move || {
            let mut draft = ed.draft.borrow_mut();
            let c = &mut draft.config;
            if pomo.enables_expansion() {
                c.break_every = every.value() as u32;
                c.break_length = length.value() as u32;
            } else {
                c.break_every = 0;
                c.break_length = 0;
            }
        }
    };
    {
        let f = sync_pomo.clone();
        pomo.connect_enable_expansion_notify(move |_| f());
    }
    {
        let f = sync_pomo.clone();
        every.connect_value_notify(move |_| f());
    }
    length.connect_value_notify(move |_| sync_pomo());
    if locked {
        allowance
            .adjustment()
            .set_upper(original.allowance_minutes as f64);
        pomo.set_sensitive(false);
    }
    breaks.add(&pomo);
    prefs.add(&breaks);

    // ------------------------------------------------------------- delete
    if existing.is_some() {
        let danger = group("", "");
        let del = adw::ButtonRow::builder()
            .title("Delete Block")
            .start_icon_name("user-trash-symbolic")
            .build();
        del.add_css_class("destructive-action");
        del.set_sensitive(!locked);
        let ed = ed.clone();
        del.connect_activated(move |del_btn| {
            let focus_guard = AsyncFocusGuard::capture(del_btn);
            let d = adw::AlertDialog::new(
                Some("Delete this block?"),
                Some(&format!(
                    "“{}” and its settings will be removed.",
                    ed.draft.borrow().original.name
                )),
            );
            d.add_response("cancel", "Cancel");
            d.add_response("delete", "Delete");
            d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
            let (ed2, del_btn) = (ed.clone(), del_btn.clone());
            d.connect_response(None, move |_, r| {
                if r == "delete"
                    && let Some(id) = ed2.id.clone()
                {
                    del_btn.set_sensitive(false);
                    let block_name = ed2.draft.borrow().original.name.clone();
                    let (ed3, del_btn, id_rpc, id_cd, focus_guard) = (
                        ed2.clone(),
                        del_btn.clone(),
                        id.clone(),
                        id,
                        focus_guard.clone(),
                    );
                    ed2.ctx.store.run_and_refresh(
                        move |c| c.delete_block(&id_rpc),
                        move |res| match res {
                            Ok(()) => {
                                ed3.ctx.blocks_nav.pop();
                                ed3.ctx.toast("Block deleted");
                            }
                            Err(ClientError::Refused {
                                code: Some(ErrorCode::Cooldown),
                                ..
                            }) => {
                                del_btn.set_sensitive(true);
                                let id_op = id_cd.clone();
                                let ctx_done = ed3.ctx.clone();
                                dialogs::confirm_action_with_cooldown(
                                    &ed3.ctx,
                                    id_cd,
                                    dialogs::CooldownDialogSpec {
                                        action: ExitCooldownAction::Delete,
                                        window_title: "Delete block".into(),
                                        heading: format!("Delete “{block_name}”?"),
                                        description: "Deleting an active block requires a short \
                                                      cooldown to help you stick with your focus \
                                                      session. You can cancel at any time to keep \
                                                      it running."
                                            .into(),
                                        confirm_label: "Delete Block".into(),
                                        ready_detail: "You can now delete the block, or keep it \
                                                       running."
                                            .into(),
                                        destructive: true,
                                        arm_on_open: false,
                                    },
                                    Arc::new(move |c| c.delete_block(&id_op)),
                                    move || {
                                        ctx_done.blocks_nav.pop();
                                        ctx_done.toast("Block deleted");
                                    },
                                );
                            }
                            Err(e) => {
                                ed3.ctx.toast(&crate::util::log_and_format_client_error(&e));
                                del_btn.set_sensitive(true);
                                focus_guard.restore();
                            }
                        },
                    );
                }
            });
            d.present(Some(&ed.ctx.window));
        });
        danger.add(&del);
        prefs.add(&danger);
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
            }
        });
    }
    {
        let ed_cancel = Rc::downgrade(&ed);
        page.connect_destroy(move |_| {
            if let Some(ed) = ed_cancel.upgrade() {
                ed.cancel_import();
            }
        });
    }

    let confirm_discard: ConfirmDiscardFn = {
        let (ed, prefs, name) = (ed.clone(), prefs.clone(), name.clone());
        Rc::new(move |on_discard: DiscardAction| {
            if !ed.is_dirty() {
                on_discard();
                return;
            }
            if ed.discard_dialog_open.replace(true) {
                return;
            }
            let prev_focus = gtk::prelude::GtkWindowExt::focus(&ed.ctx.window);
            let d = adw::AlertDialog::new(
                Some("Discard unsaved changes?"),
                Some("Your changes to this block haven't been saved yet."),
            );
            d.add_response("keep", "Keep Editing");
            d.add_response("discard", "Discard Changes");
            d.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
            d.set_default_response(Some("keep"));
            d.set_close_response("keep");
            let (ed2, prefs, name) = (ed.clone(), prefs.clone(), name.clone());
            d.connect_response(None, move |_, r| {
                ed2.discard_dialog_open.set(false);
                if r == "discard" {
                    on_discard();
                } else {
                    ed2.ctx.go("blocks");
                    if let Some(prev) = &prev_focus
                        && prev.is_visible()
                        && prev.is_sensitive()
                        && prev.is_ancestor(prefs.upcast_ref::<gtk::Widget>())
                    {
                        prev.grab_focus();
                    } else {
                        name.grab_focus();
                    }
                }
            });
            d.present(Some(&ed.ctx.window));
        })
    };
    let request_pop: Rc<dyn Fn()> = {
        let (ed, confirm_discard) = (ed.clone(), confirm_discard.clone());
        Rc::new(move || {
            let ctx = ed.ctx.clone();
            confirm_discard(Rc::new(move || {
                ctx.blocks_nav.pop();
            }));
        })
    };
    {
        let request_pop = request_pop.clone();
        back_btn.connect_clicked(move |_| request_pop());
    }
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let request_pop = request_pop.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            let nav_mods = gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK;
            let is_escape = key == gdk::Key::Escape && !mods.intersects(nav_mods);
            let is_alt_left = key == gdk::Key::Left
                && mods.contains(gdk::ModifierType::ALT_MASK)
                && !mods
                    .intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SUPER_MASK);
            if is_escape || is_alt_left {
                request_pop();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        page.add_controller(key_ctrl);
    }
    {
        let ed_dirty = ed.clone();
        ctx.register_editor_guard(
            &page,
            Rc::new(move || ed_dirty.is_dirty()),
            confirm_discard.clone(),
        );
    }

    {
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.set_scope(gtk::ShortcutScope::Managed);
        let save_btn = save.clone();
        let action = gtk::CallbackAction::new(move |_, _| {
            if save_btn.is_sensitive() && save_btn.is_mapped() {
                save_btn.emit_clicked();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Control>s"),
            Some(action),
        ));
        page.add_controller(shortcuts);
    }
    {
        let (ed, password_error) = (ed.clone(), password_error.clone());
        save.connect_clicked(move |btn| {
            if !commit_pending_site(&ed) {
                ed.add_site.grab_focus();
                return;
            }
            if !commit_pending_exception(&ed) {
                ed.add_exception.grab_focus();
                return;
            }
            if !commit_pending_app(&ed) {
                ed.add_app.grab_focus();
                return;
            }
            let (cfg, original) = {
                let d = ed.draft.borrow();
                (d.config.clone(), d.original.clone())
            };
            let original_lock = original.lock;
            let original_protect = original.protect_until;
            if cfg.lock == LockKind::Password && ed.password.text().is_empty() && !has_password {
                password_error.set("Enter a password for the password lock");
                ed.password.grab_focus();
                return;
            }
            password_error.clear();
            let pw = Some(ed.password.text().to_string()).filter(|p| !p.is_empty());
            let id_opt = ed.id.clone();
            let is_edit = id_opt.is_some();
            let focus_guard = AsyncFocusGuard::capture(btn);
            let do_save = {
                let (ed, btn, cfg, focus_guard) =
                    (ed.clone(), btn.clone(), cfg.clone(), focus_guard.clone());
                move || {
                    btn.set_sensitive(false);
                    let (
                        ed2,
                        btn,
                        cfg_rpc,
                        cfg_cd,
                        original_cd,
                        pw_rpc,
                        pw_cd,
                        id_rpc,
                        id_cd,
                        focus_guard,
                    ) = (
                        ed.clone(),
                        btn.clone(),
                        cfg.clone(),
                        cfg.clone(),
                        original.clone(),
                        pw.clone(),
                        pw.clone(),
                        id_opt.clone(),
                        id_opt.clone(),
                        focus_guard.clone(),
                    );
                    ed.ctx.store.run_and_refresh(
                        move |c| match &id_rpc {
                            Some(id) => c.update_block(id, cfg_rpc, pw_rpc).map(|()| None),
                            None => c.create_block(cfg_rpc, pw_rpc).map(Some),
                        },
                        move |res| {
                            btn.set_sensitive(true);
                            match res {
                                Ok(created_id) => {
                                    if let Some(new_id) = created_id {
                                        ed2.ctx.set_editor_return_block_id(Some(new_id));
                                    }
                                    ed2.ctx.blocks_nav.pop();
                                    ed2.ctx
                                        .toast(if is_edit { "Saved" } else { "Block created" });
                                }
                                Err(ClientError::Refused {
                                    code: Some(ErrorCode::Cooldown),
                                    ..
                                }) => {
                                    if let Some(id) = id_cd {
                                        let reasons = weakening_reasons(
                                            &original_cd,
                                            &cfg_cd,
                                            pw_cd.is_some(),
                                        );
                                        let description = if reasons.is_empty() {
                                            "Weakening an active block requires a short cooldown \
                                             to help you stick with your focus session. You can \
                                             cancel at any time to keep it running."
                                                .to_string()
                                        } else {
                                            format!(
                                                "Saving changes that weaken an active block ({}) \
                                                 requires a short cooldown to help you stick with \
                                                 your focus session. You can cancel at any time \
                                                 to keep it running.",
                                                reasons.join(", ")
                                            )
                                        };
                                        let id_op = id.clone();
                                        let ctx_done = ed2.ctx.clone();
                                        dialogs::confirm_action_with_cooldown(
                                            &ed2.ctx,
                                            id,
                                            dialogs::CooldownDialogSpec {
                                                action: ExitCooldownAction::Update,
                                                window_title: "Save weakening changes".into(),
                                                heading: format!("Weaken “{}”?", original_cd.name),
                                                description,
                                                confirm_label: "Save Changes".into(),
                                                ready_detail: "You can now save your changes, or \
                                                               keep the block running as it is."
                                                    .into(),
                                                destructive: true,
                                                arm_on_open: false,
                                            },
                                            Arc::new(move |c| {
                                                c.update_block(
                                                    &id_op,
                                                    cfg_cd.clone(),
                                                    pw_cd.clone(),
                                                )
                                            }),
                                            move || {
                                                ctx_done.blocks_nav.pop();
                                                ctx_done.toast("Saved");
                                            },
                                        );
                                    } else {
                                        ed2.ctx.toast("Cooldown active. Try again shortly.");
                                        focus_guard.restore();
                                    }
                                }
                                Err(e) => {
                                    ed2.ctx.toast(&crate::util::log_and_format_client_error(&e));
                                    focus_guard.restore();
                                }
                            }
                        },
                    );
                }
            };
            let needs_protect_confirm = cfg.lock.is_strict()
                && cfg.protect_until > deepwork_core::now()
                && (!is_edit || (cfg.protect_until - original_protect).abs() > 1.0);
            let proceed_with_protect_check = {
                let (ed, cfg) = (ed.clone(), cfg.clone());
                move || {
                    if needs_protect_confirm {
                        let until = format_time(cfg.protect_until);
                        let d = adw::AlertDialog::new(
                            Some("Protect settings with strict lock?"),
                            Some(&format!(
                                "“{}” uses {} lock and its settings will stay protected until {until}.\n\n\
                                 You will not be able to stop, delete, or weaken this block until then.",
                                cfg.name,
                                cfg.lock.label(),
                            )),
                        );
                        d.add_response("cancel", "Cancel");
                        d.add_response("confirm", "Protect Settings");
                        d.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
                        d.set_default_response(Some("cancel"));
                        d.set_close_response("cancel");
                        d.connect_response(None, move |_, resp| {
                            if resp == "confirm" {
                                do_save();
                            }
                        });
                        d.present(Some(&ed.ctx.window));
                    } else {
                        do_save();
                    }
                }
            };
            if needs_hardcore_confirm(cfg.lock, original_lock) {
                confirm_hardcore(&ed, proceed_with_protect_check);
            } else {
                proceed_with_protect_check();
            }
        });
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_protect_date_rejects_past_and_unlocked() {
        let now = 1_700_000_000.0;
        assert_eq!(
            validate_protect_date(now - 1.0, now, LockKind::Strict),
            Err("Pick a date in the future")
        );
        assert_eq!(
            validate_protect_date(now, now, LockKind::Strict),
            Err("Pick a date in the future")
        );
        assert_eq!(
            validate_protect_date(now + 3600.0, now, LockKind::None),
            Err("Choose a lock type first")
        );
        assert_eq!(
            validate_protect_date(now + 3600.0, now, LockKind::Strict),
            Ok(())
        );
        assert_eq!(
            validate_protect_date(now + MAX_PROTECT_SECONDS, now, LockKind::Strict),
            Ok(())
        );
        assert_eq!(
            validate_protect_date(now + MAX_PROTECT_SECONDS + 1.0, now, LockKind::Strict),
            Err("Protection date can be at most 90 days from now")
        );
    }

    #[test]
    fn initial_protect_date_prefers_future_timestamp_or_tomorrow() {
        let now = deepwork_core::now();
        let future = now + 10.0 * 86_400.0;
        let expected_future = glib::DateTime::from_unix_local(future as i64).unwrap();
        let resolved = initial_protect_date(future, now).unwrap();
        assert_eq!(
            (resolved.year(), resolved.month(), resolved.day_of_month()),
            (
                expected_future.year(),
                expected_future.month(),
                expected_future.day_of_month()
            )
        );

        let expected_tomorrow = glib::DateTime::now_local().unwrap().add_days(1).unwrap();
        let fallback = initial_protect_date(0.0, now).unwrap();
        assert_eq!(
            (fallback.year(), fallback.month(), fallback.day_of_month()),
            (
                expected_tomorrow.year(),
                expected_tomorrow.month(),
                expected_tomorrow.day_of_month()
            )
        );
    }

    #[test]
    fn list_app_names_filters_by_os_and_prefers_installed_names() {
        let social = lists::get("social").expect("social list");
        let linux_names = list_app_names_for(social, lists::TargetOs::Linux, &[]);
        assert_eq!(linux_names, vec!["Tokodon", "Tuba"]);

        let mac_names = list_app_names_for(social, lists::TargetOs::MacOs, &[]);
        assert!(mac_names.is_empty());

        let win_names = list_app_names_for(social, lists::TargetOs::Windows, &[]);
        assert_eq!(
            win_names,
            vec!["Facebook", "Instagram", "LinkedIn", "TikTok", "X (Twitter)"]
        );
        assert!(
            win_names.iter().all(|n| !n.contains('_')),
            "Windows preview should show friendly labels, not AppX IDs: {win_names:?}"
        );

        let installed = vec![AppEntry {
            name: "Tokodon (Custom)".into(),
            icon: apps::LazyIcon::none(),
            rules: vec!["org.kde.tokodon".into(), "tokodon".into()],
            allow_path: None,
            detail: "org.kde.tokodon".into(),
        }];
        let resolved = list_app_names_for(social, lists::TargetOs::Linux, &installed);
        assert_eq!(resolved, vec!["Tokodon (Custom)", "Tuba"]);
    }
}

//! Create / edit a block.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::lists;
use deepwork_core::model::{AppMode, COLORS, LockKind};
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{describe_schedule, format_time};
use gtk::{gdk, glib};

use crate::a11y;
use crate::apps::{self, AppEntry};
use crate::dialogs;
use crate::util::{FormError, clear_listbox, dot, icon_button, list_summary, text_button};
use crate::widgets::schedule::ScheduleGrid;
use crate::window::Ctx;

mod blocking_rules;
mod draft;

use blocking_rules::{build_app_group, build_website_group};
use draft::BlockDraft;

struct Editor {
    ctx: Rc<Ctx>,
    id: Option<String>,
    draft: RefCell<BlockDraft>,
    sites: gtk::ListBox,
    apps: gtk::ListBox,
    sites_group: adw::PreferencesGroup,
    apps_group: adw::PreferencesGroup,
    add_app: adw::EntryRow,
    choose_app: gtk::Button,
    lists: gtk::ListBox,
    lists_group: adw::PreferencesGroup,
    installed: Vec<AppEntry>,
}

/// Hardcore takes administrator rights away, so make sure that's wanted.
/// Cancelling switches the lock row back to the `previous` position.
fn confirm_hardcore(ed: &Rc<Editor>, row: &adw::ComboRow, previous: u32) {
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
    let row = row.clone();
    d.connect_response(None, move |_, r| {
        if r != "hardcore" {
            row.set_selected(previous);
        }
    });
    d.present(Some(&ed.ctx.window));
}

fn render_lists(ed: &Rc<Editor>) {
    clear_listbox(&ed.lists);
    let ids = ed.draft.borrow().config.lists.clone();
    ed.lists_group.set_title(&if ids.is_empty() {
        "Filter lists".to_string()
    } else {
        format!("Filter lists ({})", ids.len())
    });
    for id in &ids {
        let Some(l) = lists::get(id) else { continue };
        let row = adw::ExpanderRow::builder()
            .title(glib::markup_escape_text(l.name).as_str())
            .subtitle(list_summary(l))
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(l.icon));
        let rm = icon_button("user-trash-symbolic", "Remove list");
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
        if !l.apps.is_empty() {
            let names: Vec<String> = l
                .apps
                .iter()
                .map(|a| apps::describe_rule(a, &ed.installed).0)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            let r = adw::ActionRow::builder()
                .title("Applications")
                .subtitle(glib::markup_escape_text(&names.join(", ")).as_str())
                .subtitle_selectable(true)
                .build();
            row.add_row(&r);
        }
        ed.lists.append(&row);
    }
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

pub fn open(ctx: &Rc<Ctx>, existing: Option<&BlockStatus>) {
    let cfg = existing.map(|b| b.config.clone()).unwrap_or_default();
    let locked = existing.is_some_and(|b| b.locked);
    let has_password = existing.is_some_and(|b| b.has_password);
    let ed = Rc::new(Editor {
        ctx: ctx.clone(),
        id: existing.map(|b| b.id.clone()),
        draft: RefCell::new(BlockDraft::new(cfg.clone(), locked)),
        sites: boxed_list(),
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
        apps_group: group("Applications", ""),
        add_app: adw::EntryRow::builder().show_apply_button(true).build(),
        choose_app: gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .label("Choose app")
                    .icon_name("view-app-grid-symbolic")
                    .build(),
            )
            .build(),
        installed: apps::installed(),
    });
    // Features the service can't provide on this OS.
    let caps = ctx.store.capabilities();
    for (group, ok, what) in [
        (&ed.sites_group, caps.websites, "Blocking websites"),
        (&ed.apps_group, caps.apps, "Blocking applications"),
    ] {
        if !ok {
            group.set_description(Some(&format!("{what} isn't available on {} yet.", caps.os)));
            group.set_sensitive(false);
        }
    }

    let page_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let locked_hint = match cfg.app_mode {
        AppMode::Block => "You can add lists, websites, apps and times, but not remove anything.",
        AppMode::Allow => {
            "You can add lists, websites and times, or remove allowed apps, but not weaken the block."
        }
    };
    let banner = adw::Banner::new(&match existing {
        Some(b) if b.locked && !b.active && b.protected => format!(
            "Protected until {}. {locked_hint}",
            format_time(b.config.protect_until)
        ),
        _ => format!("This block is locked. {locked_hint}"),
    });
    banner.set_revealed(locked);
    if let Some(b) = existing
        .filter(|b| b.locked && matches!(b.config.lock, LockKind::Random | LockKind::Password))
    {
        banner.set_button_label(Some("Unlock…"));
        let (ctx, b) = (ctx.clone(), b.clone());
        banner.connect_button_clicked(move |_| {
            let ctx2 = ctx.clone();
            let id = b.id.clone();
            // Reopen the editor so it reflects the unlocked state.
            let reopen: Rc<dyn Fn()> = Rc::new(move || {
                ctx2.blocks_nav.pop();
                if let Some(fresh) = ctx2.store.block(&id) {
                    open(&ctx2, Some(&fresh));
                }
            });
            dialogs::unlock_then(&ctx, &b, reopen);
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
    let mut first: Option<gtk::ToggleButton> = None;
    for c in COLORS {
        let b = a11y::radio_toggle(&dot(c), c);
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
    let add_lists = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .label("Add lists")
                .icon_name("view-list-symbolic")
                .build(),
        )
        .build();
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

    build_website_group(&ed);
    prefs.add(&ed.sites_group);
    build_app_group(&ed, &caps);
    prefs.add(&ed.apps_group);

    // ------------------------------------------------------------- schedule
    let sched_group = group(
        "Schedule",
        "Turn the block on automatically. Drag across the grid to pick times.",
    );
    let sched_switch = adw::SwitchRow::builder()
        .title("Block on a schedule")
        .subtitle(describe_schedule(&cfg.schedule))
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
    sched_hint.add_prefix(&gtk::Image::from_icon_name("dialog-information-symbolic"));
    sched_hint.set_visible(cfg.schedule_enabled && cfg.lock == LockKind::None);
    sched_group.add(&sched_hint);
    if locked && cfg.schedule_enabled {
        // The daemon refuses turning a locked schedule off, so don't offer it.
        sched_switch.set_sensitive(false);
        sched_switch.set_subtitle(&format!(
            "{} · locked until the block is off",
            describe_schedule(&cfg.schedule)
        ));
    }
    let grid = ScheduleGrid::new();
    grid.set_ranges(&cfg.schedule);
    if locked && cfg.schedule_enabled {
        grid.set_fixed(&cfg.schedule);
    }
    let grid_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .build();
    grid_card.add_css_class("schedule-card");
    grid_card.append(&grid.widget);
    let preset_row = gtk::Box::builder()
        .spacing(6)
        .halign(gtk::Align::Center)
        .build();
    let day = |d: u32, a: u32, b: u32| [d * 1440 + a, d * 1440 + b];
    let schedule_presets: Vec<(&str, Vec<[u32; 2]>)> = vec![
        ("Workdays 9–5", (0..5).map(|d| day(d, 540, 1020)).collect()),
        ("Evenings", (0..7).map(|d| day(d, 1200, 1440)).collect()),
        ("Mornings", (0..7).map(|d| day(d, 360, 720)).collect()),
        ("Clear", vec![]),
    ];
    {
        let ed = ed.clone();
        let sub = sched_switch.clone();
        grid.connect_changed(move |ranges| {
            sub.set_subtitle(&describe_schedule(&ranges));
            ed.draft.borrow_mut().config.schedule = ranges;
        });
    }
    for (label, ranges) in schedule_presets {
        let b = gtk::Button::builder().label(label).build();
        b.add_css_class("flat");
        let (ed, grid, sub) = (ed.clone(), grid.clone(), sched_switch.clone());
        b.connect_clicked(move |_| {
            let mut merged = if label == "Clear" {
                vec![]
            } else {
                ed.draft.borrow().config.schedule.clone()
            };
            merged.extend(ranges.iter().copied());
            let merged = deepwork_core::model::normalize_schedule(&merged);
            let merged = if ed.draft.borrow().locked && ed.draft.borrow().original.schedule_enabled
            {
                // Can't clear locked time; keep the original ranges.
                let mut m = merged;
                m.extend(ed.draft.borrow().original.schedule.iter().copied());
                deepwork_core::model::normalize_schedule(&m)
            } else {
                merged
            };
            grid.set_ranges(&merged);
            sub.set_subtitle(&describe_schedule(&merged));
            ed.draft.borrow_mut().config.schedule = merged;
        });
        preset_row.append(&b);
    }
    grid_card.append(&preset_row);
    sched_group.add(&grid_card);
    {
        let ed = ed.clone();
        let card = grid_card.clone();
        card.set_sensitive(cfg.schedule_enabled);
        let hint = sched_hint.clone();
        sched_switch.connect_active_notify(move |s| {
            ed.draft.borrow_mut().config.schedule_enabled = s.is_active();
            card.set_sensitive(s.is_active());
            hint.set_visible(s.is_active() && ed.draft.borrow().config.lock == LockKind::None);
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
    let random_len = adw::SpinRow::with_range(8.0, 500.0, 8.0);
    random_len.set_title("Characters to type");
    random_len.set_subtitle("Longer is harder to get through on a whim");
    random_len.set_value(cfg.random_length as f64);
    let password = adw::PasswordEntryRow::builder()
        .title(if has_password {
            "New password (leave empty to keep)"
        } else {
            "Password"
        })
        .build();
    let password_error = FormError::new(&password);
    password_error.clear_on_changed(&password);
    let sync_lock_rows = {
        let (random_len, password, password_error) =
            (random_len.clone(), password.clone(), password_error.clone());
        move |k: LockKind| {
            random_len.set_visible(k == LockKind::Random);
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
    hardcore_row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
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
    let protect_error = FormError::new(&cal);
    let cal_status = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "dim-label"])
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
        .popover(&pop)
        .valign(gtk::Align::Center)
        .build();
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
        let (date_btn, protect_sub) = (date_btn.clone(), set_protect_subtitle.clone());
        let prev = Rc::new(Cell::new(lock_row.selected()));
        let kinds = kinds.clone();
        lock_row.connect_selected_notify(move |row| {
            let k = kinds[row.selected() as usize];
            let old = prev.replace(row.selected());
            if k == LockKind::Hardcore && kinds[old as usize] != LockKind::Hardcore {
                confirm_hardcore(&ed, row, old);
            }
            row.set_subtitle(k.description());
            ed.draft.borrow_mut().config.lock = k;
            sync_lock_rows(k);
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
    if locked {
        // Mirror the daemon's rules so the form only offers allowed changes.
        lock_row.set_sensitive(false);
        password.set_sensitive(false);
        random_len.adjustment().set_lower(cfg.random_length as f64);
    }
    lock_group.add(&lock_row);
    lock_group.add(&hardcore_row);
    lock_group.add(&random_len);
    lock_group.add(&password);

    lock_group.add(&protect_row);
    lock_group.add(password_error.widget());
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
            .set_upper(cfg.allowance_minutes as f64);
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
                    let (ed3, del_btn) = (ed2.clone(), del_btn.clone());
                    ed2.ctx.act(
                        move |c| c.delete_block(&id),
                        move |res| {
                            if res.is_some() {
                                ed3.ctx.blocks_nav.pop();
                                ed3.ctx.toast("Block deleted");
                            } else {
                                del_btn.set_sensitive(true);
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
        .build();
    {
        let (ed, password_error) = (ed.clone(), password_error.clone());
        save.connect_clicked(move |btn| {
            let cfg = ed.draft.borrow().config.clone();
            if cfg.lock == LockKind::Password && password.text().is_empty() && !has_password {
                password_error.set("Enter a password for the password lock");
                password.grab_focus();
                return;
            }
            password_error.clear();
            let pw = Some(password.text().to_string()).filter(|p| !p.is_empty());
            let id_opt = ed.id.clone();
            let is_edit = id_opt.is_some();
            btn.set_sensitive(false);
            let (ed2, btn) = (ed.clone(), btn.clone());
            ed.ctx.act(
                move |c| match &id_opt {
                    Some(id) => c.update_block(id, cfg, pw),
                    None => c.create_block(cfg, pw).map(|_| ()),
                },
                move |res| {
                    btn.set_sensitive(true);
                    if res.is_some() {
                        ed2.ctx.blocks_nav.pop();
                        ed2.ctx
                            .toast(if is_edit { "Saved" } else { "Block created" });
                    }
                },
            );
        });
    }
    ctx.go("blocks");
    ctx.blocks_nav.push(&page);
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
}

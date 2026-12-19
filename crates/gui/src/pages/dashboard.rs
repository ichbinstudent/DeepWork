//! "Focus" page: what's running now and a quick way to start something.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{format_clock, format_duration, format_time, model::today_key};

use crate::a11y;
use crate::dialogs;
use crate::editor;
use crate::util::{
    badge, block_summary, decorative_lock_icon, dot, icon_button, icon_button_labeled, live_line,
    pill, plural, rebuild_listbox, set_accessible_name, set_control_name, set_row_key,
    short_duration, signature, text_button,
};
use crate::widgets::ring::{Ring, RingColor, RingMode};
use crate::window::Ctx;

/// Tracks the denominator for the hero break countdown ring without requiring
/// wire-protocol changes. Pomodoro breaks use `BlockConfig::break_length`;
/// manual breaks use the initial observed duration of the active pause window.
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct BreakRingTracker {
    observed_until: Option<f64>,
    initial_duration: f64,
}

impl BreakRingTracker {
    pub fn reset(&mut self) {
        self.observed_until = None;
        self.initial_duration = 0.0;
    }

    pub fn progress(&mut self, active: &[&BlockStatus], now: f64) -> (f64, f64) {
        let mut back = f64::MAX;
        let mut known_total: Option<f64> = None;

        for b in active {
            let (b_back, b_total) = if b.paused {
                (b.pause_until, None)
            } else {
                let rem = b.pomodoro.map(|p| p.1).unwrap_or(0.0);
                let total = if b.config.break_length > 0 {
                    Some(b.config.break_length as f64 * 60.0)
                } else {
                    None
                };
                (now + rem, total)
            };
            if b_back < back {
                back = b_back;
                known_total = b_total;
            }
        }

        if back == f64::MAX {
            self.reset();
            return (now, 0.0);
        }

        let remaining = (back - now).max(0.0);
        let denom = if let Some(total) = known_total {
            self.observed_until = Some(back);
            self.initial_duration = total.max(remaining);
            self.initial_duration
        } else {
            let same_window = self
                .observed_until
                .is_some_and(|prev| (prev - back).abs() <= 2.0);
            if same_window {
                self.initial_duration = self.initial_duration.max(remaining);
            } else {
                self.observed_until = Some(back);
                self.initial_duration = remaining;
            }
            self.initial_duration
        };
        let frac = if denom > 0.0 {
            (remaining / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (back, frac)
    }
}

pub(crate) fn format_focus_subtitle(what_text: &str, until: &str, ui_suffix: &str) -> String {
    if what_text.is_empty() {
        format!("Focus mode is on until {until}{ui_suffix}")
    } else {
        format!("Blocking {what_text} until {until}{ui_suffix}")
    }
}

fn active_row(ctx: &Rc<Ctx>, b: &BlockStatus) -> (gtk::ListBoxRow, gtk::Label, BlockStatus) {
    let title = gtk::Label::builder()
        .label(&b.config.name)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["title"])
        .build();
    let subtitle = gtk::Label::builder()
        .label(live_line(b, deepwork_core::now()))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["subtitle", "dim-label", "caption"])
        .build();
    let text_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    text_box.append(&title);
    text_box.append(&subtitle);

    let header_box = gtk::Box::builder()
        .spacing(12)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    header_box.append(&dot(&b.config.color));
    header_box.append(&text_box);

    let actions = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .valign(gtk::Align::Center)
        .build();

    let (text, class) = badge(b);
    actions.append(&pill(text, class));

    if b.paused {
        let btn = text_button("End Break", &["flat"]);
        set_control_name(&btn, "break");
        let (ctx, id) = (ctx.clone(), b.id.clone());
        btn.connect_clicked(move |b| {
            b.set_sensitive(false);
            let (b, id) = (b.clone(), id.clone());
            ctx.act(move |c| c.end_break(&id), move |_| b.set_sensitive(true));
        });
        actions.append(&btn);
    } else if b.config.allowance_minutes > 0 && b.allowance_left >= 60.0 {
        let now = deepwork_core::now();
        let cooldown = (b.break_cooldown_until - now).max(0.0);
        let (tooltip, accessible) = if cooldown > 0.0 {
            (
                format!("Break cooldown ({} left)", format_duration(cooldown)),
                format!("Break cooldown for {}", b.config.name),
            )
        } else {
            (
                format!(
                    "Take a break ({} left today)",
                    format_duration(b.allowance_left)
                ),
                format!("Take a break from {}", b.config.name),
            )
        };
        let btn = icon_button_labeled("dw-coffee-symbolic", &tooltip, &accessible);
        set_control_name(&btn, "break");
        let (ctx, id) = (ctx.clone(), b.id.clone());
        btn.connect_clicked(move |_| {
            if let Some(b) = ctx.store.block(&id) {
                dialogs::take_break(&ctx, &b);
            }
        });
        actions.append(&btn);
    }

    let more = icon_button_labeled(
        "list-add-symbolic",
        "Add time",
        &format!("Add time to {}", b.config.name),
    );
    set_control_name(&more, "add-time");
    {
        let (ctx, id) = (ctx.clone(), b.id.clone());
        more.connect_clicked(move |_| {
            if let Some(b) = ctx.store.block(&id) {
                dialogs::start(&ctx, &b, None);
            }
        });
    }
    actions.append(&more);

    let now = deepwork_core::now();
    let in_grace = b.undo_grace_until > now;
    if b.locked && !in_grace {
        let unlockable = !b.protected
            && matches!(
                b.config.lock,
                LockKind::Random | LockKind::Password | LockKind::Cooldown
            );
        let claimable = b.config.lock == LockKind::Cooldown && b.cooldown_claim_until > now;
        if unlockable && claimable {
            let btn = text_button("Confirm Unlock", &["flat", "error"]);
            set_control_name(&btn, "unlock");
            let (ctx, id) = (ctx.clone(), b.id.clone());
            btn.connect_clicked(move |_| {
                if let Some(b) = ctx.store.block(&id) {
                    dialogs::unlock(&ctx, &b);
                }
            });
            actions.append(&btn);
        } else {
            let label = if unlockable {
                format!("Unlock {}", b.config.name)
            } else {
                format!("{} is locked", b.config.name)
            };
            let tooltip = if b.config.lock == LockKind::Cooldown && b.cooldown_unlock_at > now {
                "Cooldown pending"
            } else if unlockable {
                "Unlock"
            } else {
                "Locked"
            };
            let btn = icon_button_labeled("changes-prevent-symbolic", tooltip, &label);
            set_control_name(&btn, "unlock");
            let (ctx, id) = (ctx.clone(), b.id.clone());
            btn.connect_clicked(move |_| {
                if let Some(b) = ctx.store.block(&id) {
                    dialogs::unlock(&ctx, &b);
                }
            });
            actions.append(&btn);
        }
    } else {
        let stop = text_button(if in_grace { "Undo" } else { "Stop" }, &["flat", "error"]);
        set_control_name(&stop, "stop");
        let (ctx, id) = (ctx.clone(), b.id.clone());
        stop.connect_clicked(move |btn| {
            if let Some(b) = ctx.store.block(&id) {
                if b.config.lock == LockKind::None {
                    dialogs::confirm_stop(&ctx, &b);
                } else {
                    btn.set_sensitive(false);
                    let (btn, id) = (btn.clone(), id.clone());
                    ctx.act(move |c| c.stop_block(&id), move |_| btn.set_sensitive(true));
                }
            }
        });
        actions.append(&stop);
    }

    let outer = adw::WrapBox::builder()
        .child_spacing(12)
        .line_spacing(8)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .build();
    outer.append(&header_box);
    outer.append(&actions);

    let row = gtk::ListBoxRow::builder()
        .activatable(false)
        .child(&outer)
        .build();
    set_row_key(&row, &b.id);
    (row, subtitle, b.clone())
}

fn idle_row(ctx: &Rc<Ctx>, b: &BlockStatus) -> adw::ActionRow {
    let summary = block_summary(&b.config);
    let row = adw::ActionRow::builder()
        .title(glib_escape(&b.config.name))
        .subtitle(glib_escape(&summary))
        .activatable(true)
        .build();
    set_row_key(&row, &b.id);
    row.add_prefix(&dot(&b.config.color));
    if b.config.lock != LockKind::None {
        row.add_suffix(&decorative_lock_icon(b.config.lock));
    }
    let start = text_button("Start", &[]);
    set_control_name(&start, "start");
    {
        let (ctx, b) = (ctx.clone(), b.clone());
        start.connect_clicked(move |_| dialogs::start(&ctx, &b, None));
    }
    row.add_suffix(&start);
    let (ctx, b) = (ctx.clone(), b.clone());
    row.connect_activated(move |_| editor::open(&ctx, Some(&b)));
    row
}

fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let new_btn = icon_button("list-add-symbolic", "New block");
    {
        let ctx = ctx.clone();
        new_btn.connect_clicked(move |_| editor::open(&ctx, None));
    }
    header.pack_start(&new_btn);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 28);

    // ---------------------------------------------------------------- hero
    let hero = gtk::Box::builder().spacing(32).build();
    hero.add_css_class("hero");
    let ring = Ring::new(176);
    hero.append(&ring.widget);
    let info = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    let title = a11y::heading_label("", 1, "hero-title");
    title.set_xalign(0.0);
    title.set_wrap(true);
    let subtitle = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["hero-subtitle"])
        .build();
    info.append(&title);
    info.append(&subtitle);

    let quick = adw::WrapBox::builder()
        .child_spacing(8)
        .line_spacing(8)
        .margin_top(14)
        .build();
    let choices = gtk::StringList::new(&[]);
    let dropdown = gtk::DropDown::builder()
        .model(&choices)
        .valign(gtk::Align::Center)
        .build();
    set_accessible_name(&dropdown, "Block to start");
    let start_btn = text_button("Start…", &["pill", "suggested-action"]);
    let create_btn = text_button("Create Your First Block", &["pill", "suggested-action"]);
    quick.append(&dropdown);
    quick.append(&start_btn);
    quick.append(&create_btn);
    info.append(&quick);
    hero.append(&info);
    ctx.narrow.add_setter(
        &hero,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    content.append(&hero);

    let choice_ids: Rc<RefCell<Vec<String>>> = Rc::default();
    {
        let (ctx, ids, dd) = (ctx.clone(), choice_ids.clone(), dropdown.clone());
        start_btn.connect_clicked(move |_| {
            let id = ids.borrow().get(dd.selected() as usize).cloned();
            if let Some(b) = id.and_then(|id| ctx.store.block(&id)) {
                dialogs::start(&ctx, &b, None);
            }
        });
    }
    {
        let ctx = ctx.clone();
        create_btn.connect_clicked(move |_| editor::open(&ctx, None));
    }

    // ---------------------------------------------------------------- lists
    let running = adw::PreferencesGroup::builder()
        .title("Running now")
        .build();
    let running_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    running_list.add_css_class("boxed-list");
    running.add(&running_list);
    content.append(&running);

    let others = adw::PreferencesGroup::builder()
        .title("Your blocks")
        .build();
    let others_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    others_list.add_css_class("boxed-list");
    others.add(&others_list);
    content.append(&others);

    // ---------------------------------------------------------------- updates
    struct DashboardBlockKey {
        id: String,
        active: bool,
        locked: bool,
        in_undo_grace: bool,
        cooldown_phase: u8,
        on_break: bool,
        paused: bool,
        can_break: bool,
        on_cooldown: bool,
        protected: bool,
    }
    let cooldown_phase = |b: &BlockStatus, now: f64| -> u8 {
        if b.cooldown_claim_until > now {
            2
        } else if b.cooldown_unlock_at > now {
            1
        } else {
            0
        }
    };
    #[derive(Default)]
    struct DashboardSig {
        initialized: bool,
        config_version: u64,
        blocks: Vec<DashboardBlockKey>,
        legacy_config_sig: String,
    }
    #[derive(Default)]
    struct EnforcingCountsCache {
        valid: bool,
        config_version: u64,
        enforcing_ids: Vec<String>,
        site_count: usize,
        allowed_site_count: Option<usize>,
        app_count: usize,
        allowed_count: Option<usize>,
    }
    let sig = Rc::new(RefCell::new(DashboardSig::default()));
    let counts_cache = Rc::new(RefCell::new(EnforcingCountsCache::default()));
    let break_tracker = Rc::new(RefCell::new(BreakRingTracker::default()));
    let live_rows: Rc<RefCell<Vec<(gtk::Label, String)>>> = Rc::default();
    let update = {
        let ctx = ctx.clone();
        move || {
            let Some(s) = ctx.store.status() else {
                return;
            };
            let now = deepwork_core::now();
            let active: Vec<&BlockStatus> = s.blocks.iter().filter(|b| b.active).collect();
            let idle: Vec<&BlockStatus> = s.blocks.iter().filter(|b| !b.active).collect();

            // Rebuild lists only when something structural changed.
            let legacy_sig = (s.config_version == 0).then(|| {
                signature(
                    &s.blocks
                        .iter()
                        .map(|b| (&b.id, &b.config))
                        .collect::<Vec<_>>(),
                )
            });
            let unchanged = {
                let prev = sig.borrow();
                prev.initialized
                    && prev.config_version == s.config_version
                    && legacy_sig
                        .as_deref()
                        .is_none_or(|ls| prev.legacy_config_sig == ls)
                    && prev.blocks.len() == s.blocks.len()
                    && prev.blocks.iter().zip(&s.blocks).all(|(k, b)| {
                        k.id == b.id
                            && k.active == b.active
                            && k.locked == b.locked
                            && k.in_undo_grace == (b.undo_grace_until > now)
                            && k.cooldown_phase == cooldown_phase(b, now)
                            && k.on_break == b.on_break
                            && k.paused == b.paused
                            && k.can_break == (b.allowance_left >= 60.0)
                            && k.on_cooldown == (b.break_cooldown_until > now)
                            && k.protected == b.protected
                    })
            };
            if !unchanged {
                {
                    let mut prev = sig.borrow_mut();
                    prev.initialized = true;
                    prev.config_version = s.config_version;
                    prev.legacy_config_sig = legacy_sig.unwrap_or_default();
                    prev.blocks = s
                        .blocks
                        .iter()
                        .map(|b| DashboardBlockKey {
                            id: b.id.clone(),
                            active: b.active,
                            locked: b.locked,
                            in_undo_grace: b.undo_grace_until > now,
                            cooldown_phase: cooldown_phase(b, now),
                            on_break: b.on_break,
                            paused: b.paused,
                            can_break: b.allowance_left >= 60.0,
                            on_cooldown: b.break_cooldown_until > now,
                            protected: b.protected,
                        })
                        .collect();
                }
                let selected = choice_ids
                    .borrow()
                    .get(dropdown.selected() as usize)
                    .cloned()
                    .or_else(crate::prefs::last_block_id);
                let ids: Vec<String> = idle.iter().map(|b| b.id.clone()).collect();
                let names: Vec<&str> = idle.iter().map(|b| b.config.name.as_str()).collect();
                choices.splice(0, choices.n_items(), &names);
                if !ids.is_empty() {
                    let pos = selected
                        .and_then(|id| ids.iter().position(|i| *i == id))
                        .unwrap_or(0);
                    dropdown.set_selected(pos as u32);
                }
                *choice_ids.borrow_mut() = ids;
                dropdown.set_visible(!idle.is_empty());
                start_btn.set_visible(!idle.is_empty());
                create_btn.set_visible(s.blocks.is_empty());

                let fallbacks: [&gtk::Widget; 3] = [
                    start_btn.upcast_ref(),
                    create_btn.upcast_ref(),
                    new_btn.upcast_ref(),
                ];
                live_rows.borrow_mut().clear();
                rebuild_listbox(&running_list, &fallbacks, |list| {
                    for b in &active {
                        let (row, subtitle, b) = active_row(&ctx, b);
                        list.append(&row);
                        live_rows.borrow_mut().push((subtitle, b.id));
                    }
                    running.set_visible(!active.is_empty());
                });
                rebuild_listbox(&others_list, &fallbacks, |list| {
                    for b in &idle {
                        list.append(&idle_row(&ctx, b));
                    }
                    others.set_visible(!idle.is_empty());
                });
            }
            for (subtitle, id) in live_rows.borrow().iter() {
                if let Some(b) = s.blocks.iter().find(|b| b.id == *id) {
                    subtitle.set_label(&live_line(b, now));
                }
            }

            // Hero
            // Only touch the classes when they change: every change restyles
            // the whole hero.
            let frozen = s.frozen_until > now;
            for (class, on) in [
                ("frozen", frozen),
                ("active", !frozen && !active.is_empty()),
            ] {
                if hero.has_css_class(class) != on {
                    if on {
                        hero.add_css_class(class);
                    } else {
                        hero.remove_css_class(class);
                    }
                }
            }
            let enforcing: Vec<&&BlockStatus> = active.iter().filter(|b| b.enforcing).collect();
            if frozen {
                break_tracker.borrow_mut().reset();
                let until = format_time(s.frozen_until);
                title.set_label("Frozen");
                subtitle.set_label(&format!("Your computer stays locked until {until}."));
                ring.set(
                    1.0,
                    RingColor::Named("blue".into()),
                    &format_clock(s.frozen_until - now),
                    "FROZEN",
                    RingMode::Frozen,
                );
                ctx.announce_change(
                    "freeze_state",
                    &format!("frozen:{until}"),
                    Some(&format!(
                        "Frozen until {until}. Your computer stays locked."
                    )),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
                ctx.record_announcement_state("hero_state", "frozen");
            } else if let Some(primary) = active.iter().max_by(|a, b| {
                a.window_end
                    .unwrap_or(0.0)
                    .total_cmp(&b.window_end.unwrap_or(0.0))
            }) {
                ctx.record_announcement_state("freeze_state", "not_frozen");
                let end = primary.window_end.unwrap_or(now);
                let start = primary.window_start.unwrap_or(now);
                if enforcing.is_empty() {
                    title.set_label("On a break");
                    let (back, frac) = break_tracker.borrow_mut().progress(&active, now);
                    let until = format_time(back);
                    subtitle
                        .set_label(&format!("Everything is unblocked until {until}. Enjoy it."));
                    ring.set(
                        frac,
                        RingColor::Named("green".into()),
                        &format_clock(back - now),
                        "BREAK",
                        RingMode::Break,
                    );
                    ctx.announce_change(
                        "hero_state",
                        "break",
                        Some(&format!(
                            "On a break. Everything is unblocked until {until}."
                        )),
                        gtk::AccessibleAnnouncementPriority::Medium,
                    );
                } else {
                    break_tracker.borrow_mut().reset();
                    title.set_label("Focus mode is on");
                    let (site_count, allowed_site_count, app_count, allowed_count) = {
                        let cache_hit = {
                            let c = counts_cache.borrow();
                            s.config_version != 0
                                && c.valid
                                && c.config_version == s.config_version
                                && c.enforcing_ids.len() == enforcing.len()
                                && c.enforcing_ids
                                    .iter()
                                    .zip(&enforcing)
                                    .all(|(id, b)| id == &b.id)
                        };
                        if cache_hit {
                            let c = counts_cache.borrow();
                            (
                                c.site_count,
                                c.allowed_site_count,
                                c.app_count,
                                c.allowed_count,
                            )
                        } else {
                            let (site_count, allowed_site_count, app_count, allowed_count) =
                                if enforcing.len() == 1
                                    && s.config_version != 0
                                    && enforcing[0].config.allowed_websites().is_none()
                                    && enforcing[0].config.allowed_apps().is_none()
                                {
                                    (
                                        enforcing[0].effective_website_count,
                                        None,
                                        enforcing[0].effective_app_count,
                                        None,
                                    )
                                } else {
                                    let sites: std::collections::BTreeSet<String> = enforcing
                                        .iter()
                                        .flat_map(|b| b.config.effective_websites())
                                        .collect();
                                    let allow_site_lists: Vec<std::collections::BTreeSet<String>> =
                                        enforcing
                                            .iter()
                                            .filter_map(|b| b.config.allowed_websites())
                                            .map(|list| list.iter().cloned().collect())
                                            .collect();
                                    let allowed_site_count =
                                        (!allow_site_lists.is_empty()).then(|| {
                                            let candidates: std::collections::BTreeSet<&str> =
                                                allow_site_lists
                                                    .iter()
                                                    .flat_map(|s| s.iter().map(String::as_str))
                                                    .collect();
                                            candidates
                                                .into_iter()
                                                .filter(|site| {
                                                    !sites.iter().any(|d| {
                                                        deepwork_core::model::domain_matches(
                                                            site, d,
                                                        )
                                                    }) && allow_site_lists.iter().all(|allow| {
                                                        allow.iter().any(|a| {
                                                            deepwork_core::model::domain_matches(
                                                                site, a,
                                                            )
                                                        })
                                                    })
                                                })
                                                .count()
                                        });
                                    let apps: std::collections::BTreeSet<String> = enforcing
                                        .iter()
                                        .flat_map(|b| b.config.effective_apps())
                                        .collect();
                                    let mut allow_lists =
                                        enforcing.iter().filter_map(|b| b.config.allowed_apps());
                                    let allowed_count = allow_lists.next().map(|first| {
                                        let mut common: std::collections::BTreeSet<String> =
                                            first.iter().map(|a| a.to_lowercase()).collect();
                                        for list in allow_lists {
                                            let set: std::collections::BTreeSet<String> =
                                                list.iter().map(|a| a.to_lowercase()).collect();
                                            common.retain(|a| set.contains(a));
                                        }
                                        for blocked in &apps {
                                            common.remove(&blocked.to_lowercase());
                                        }
                                        common.len()
                                    });
                                    (sites.len(), allowed_site_count, apps.len(), allowed_count)
                                };
                            let mut c = counts_cache.borrow_mut();
                            c.valid = s.config_version != 0;
                            c.config_version = s.config_version;
                            c.enforcing_ids = enforcing.iter().map(|b| b.id.clone()).collect();
                            c.site_count = site_count;
                            c.allowed_site_count = allowed_site_count;
                            c.app_count = app_count;
                            c.allowed_count = allowed_count;
                            (site_count, allowed_site_count, app_count, allowed_count)
                        }
                    };
                    let mut what = vec![];
                    if let Some(n) = allowed_site_count {
                        what.push(crate::util::all_websites_but(n));
                    } else if site_count > 0 {
                        what.push(plural(site_count, "website", "websites"));
                    }
                    if let Some(n) = allowed_count {
                        what.push(crate::util::all_apps_but(n));
                    } else if app_count > 0 {
                        what.push(plural(app_count, "app", "apps"));
                    }
                    let locked = active.iter().any(|b| b.locked);
                    let until = format_time(end);
                    let (ui_suffix, spoken_suffix, lock_tag) = if s.hardcore.until > now {
                        (" · hardcore", ", hardcore", "hardcore")
                    } else if locked {
                        (" · locked", ", locked", "locked")
                    } else {
                        ("", "", "unlocked")
                    };
                    let what_text = what.join(" and ");
                    subtitle.set_label(&format_focus_subtitle(&what_text, &until, ui_suffix));
                    let frac = ((end - now) / (end - start).max(1.0)).clamp(0.0, 1.0);
                    ring.set(
                        frac,
                        RingColor::Named(primary.config.color.clone()),
                        &format_clock(end - now),
                        "REMAINING",
                        RingMode::Focus,
                    );
                    let spoken = if what_text.is_empty() {
                        format!("Focus mode is on until {until}{spoken_suffix}.")
                    } else {
                        format!(
                            "Focus mode is on. Blocking {what_text} until {until}{spoken_suffix}."
                        )
                    };
                    ctx.announce_change(
                        "hero_state",
                        &format!("focus:{what_text}:{until}:{lock_tag}"),
                        Some(&spoken),
                        gtk::AccessibleAnnouncementPriority::Medium,
                    );
                }
            } else {
                break_tracker.borrow_mut().reset();
                title.set_label(if s.blocks.is_empty() {
                    "Welcome to DeepWork"
                } else {
                    "Ready to focus?"
                });
                subtitle.set_label(if s.blocks.is_empty() {
                    "Make a block of the sites and apps that pull you away, then switch it on when you need to concentrate."
                } else {
                    "Pick a block and choose how long it should run."
                });
                let today = ctx
                    .store
                    .stats()
                    .get(&today_key(now))
                    .map(|d| d.focus_seconds)
                    .unwrap_or(0.0);
                ring.set(
                    0.0,
                    RingColor::Accent,
                    &short_duration(today),
                    "FOCUSED TODAY",
                    RingMode::Idle,
                );
                let freeze_ended = ctx.announce_change(
                    "freeze_state",
                    "not_frozen",
                    Some("Freeze ended."),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
                if freeze_ended {
                    ctx.record_announcement_state("hero_state", "idle");
                } else {
                    ctx.announce_change(
                        "hero_state",
                        "idle",
                        Some(if s.blocks.is_empty() {
                            "No blocks running."
                        } else {
                            "Focus mode ended. Ready to focus."
                        }),
                        gtk::AccessibleAnnouncementPriority::Medium,
                    );
                }
            }
        }
    };
    update();
    ctx.store.subscribe_ui(update);

    crate::pages::page_shell(&content, &header).upcast()
}

#[cfg(test)]
mod tests;

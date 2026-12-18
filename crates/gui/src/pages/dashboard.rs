//! "Focus" page: what's running now and a quick way to start something.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::{format_clock, format_duration, format_time, model::today_key};

use crate::a11y;
use crate::dialogs;
use crate::editor;
use crate::util::{
    badge, block_summary, decorative_lock_icon, dot, live_line, pill, plural, rebuild_listbox,
    set_control_name, set_row_key, short_duration, signature, text_button,
};
use crate::widgets::ring::{Ring, RingColor, RingMode};
use crate::window::Ctx;

fn active_row(ctx: &Rc<Ctx>, b: &BlockStatus) -> (adw::ActionRow, BlockStatus) {
    let row = adw::ActionRow::builder()
        .title(glib_escape(&b.config.name))
        .build();
    set_row_key(&row, &b.id);
    row.set_subtitle(&live_line(b, deepwork_core::now()));
    row.add_prefix(&dot(&b.config.color));

    let (text, class) = badge(b);
    row.add_suffix(&pill(text, class));

    if b.paused {
        let btn = text_button("End Break", &["flat"]);
        set_control_name(&btn, "break");
        let (ctx, id) = (ctx.clone(), b.id.clone());
        btn.connect_clicked(move |b| {
            b.set_sensitive(false);
            let (b, id) = (b.clone(), id.clone());
            ctx.act(move |c| c.end_break(&id), move |_| b.set_sensitive(true));
        });
        row.add_suffix(&btn);
    } else if b.config.allowance_minutes > 0 && b.allowance_left >= 60.0 {
        let btn = gtk::Button::builder()
            .icon_name("dw-coffee-symbolic")
            .tooltip_text(format!(
                "Take a break ({} left today)",
                format_duration(b.allowance_left)
            ))
            .valign(gtk::Align::Center)
            .build();
        btn.add_css_class("flat");
        set_control_name(&btn, "break");
        let (ctx, b2) = (ctx.clone(), b.clone());
        btn.connect_clicked(move |_| dialogs::take_break(&ctx, &b2));
        row.add_suffix(&btn);
    }

    let more = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Add time")
        .valign(gtk::Align::Center)
        .build();
    more.add_css_class("flat");
    set_control_name(&more, "add-time");
    {
        let (ctx, id) = (ctx.clone(), b.id.clone());
        more.connect_clicked(move |_| {
            if let Some(b) = ctx.store.block(&id) {
                dialogs::start(&ctx, &b);
            }
        });
    }
    row.add_suffix(&more);

    if b.locked {
        let unlockable =
            !b.protected && matches!(b.config.lock, LockKind::Random | LockKind::Password);
        let btn = gtk::Button::builder()
            .icon_name("changes-prevent-symbolic")
            .tooltip_text(if unlockable { "Unlock" } else { "Locked" })
            .valign(gtk::Align::Center)
            .build();
        btn.add_css_class("flat");
        set_control_name(&btn, "unlock");
        let (ctx, id) = (ctx.clone(), b.id.clone());
        btn.connect_clicked(move |_| {
            if let Some(b) = ctx.store.block(&id) {
                dialogs::unlock(&ctx, &b);
            }
        });
        row.add_suffix(&btn);
    } else {
        let stop = text_button("Stop", &["flat", "error"]);
        set_control_name(&stop, "stop");
        let (ctx, id) = (ctx.clone(), b.id.clone());
        stop.connect_clicked(move |b| {
            b.set_sensitive(false);
            let (b, id) = (b.clone(), id.clone());
            ctx.act(move |c| c.stop_block(&id), move |_| b.set_sensitive(true));
        });
        row.add_suffix(&stop);
    }
    (row, b.clone())
}

fn idle_row(ctx: &Rc<Ctx>, b: &BlockStatus) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(glib_escape(&b.config.name))
        .subtitle(glib_escape(&block_summary(&b.config)))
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
        start.connect_clicked(move |_| dialogs::start(&ctx, &b));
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
    let new_btn = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("New block")
        .build();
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

    let quick = gtk::Box::builder().spacing(8).margin_top(14).build();
    let choices = gtk::StringList::new(&[]);
    let dropdown = gtk::DropDown::builder()
        .model(&choices)
        .valign(gtk::Align::Center)
        .build();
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
                dialogs::start(&ctx, &b);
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
    let sig = Rc::new(RefCell::new(String::new()));
    let live_rows: Rc<RefCell<Vec<(adw::ActionRow, String)>>> = Rc::default();
    let update = {
        let ctx = ctx.clone();
        move || {
            let Some(s): Option<Status> = ctx.store.status() else {
                return;
            };
            let now = deepwork_core::now();
            let active: Vec<&BlockStatus> = s.blocks.iter().filter(|b| b.active).collect();
            let idle: Vec<&BlockStatus> = s.blocks.iter().filter(|b| !b.active).collect();

            // Rebuild lists only when something structural changed.
            let new_sig = signature(
                &s.blocks
                    .iter()
                    .map(|b| {
                        (
                            &b.id,
                            &b.config,
                            b.active,
                            b.locked,
                            b.on_break,
                            b.paused,
                            b.allowance_left >= 60.0,
                            b.protected,
                        )
                    })
                    .collect::<Vec<_>>(),
            );
            if *sig.borrow() != new_sig {
                *sig.borrow_mut() = new_sig;
                let selected = choice_ids
                    .borrow()
                    .get(dropdown.selected() as usize)
                    .cloned();
                let ids: Vec<String> = idle.iter().map(|b| b.id.clone()).collect();
                let names: Vec<&str> = idle.iter().map(|b| b.config.name.as_str()).collect();
                choices.splice(0, choices.n_items(), &names);
                if let Some(pos) = selected.and_then(|id| ids.iter().position(|i| *i == id)) {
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
                        let (row, b) = active_row(&ctx, b);
                        list.append(&row);
                        live_rows.borrow_mut().push((row, b.id));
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
            for (row, id) in live_rows.borrow().iter() {
                if let Some(b) = s.blocks.iter().find(|b| b.id == *id) {
                    row.set_subtitle(&live_line(b, now));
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
                let sites: std::collections::BTreeSet<String> = enforcing
                    .iter()
                    .flat_map(|b| b.config.effective_websites())
                    .collect();
                let apps: std::collections::BTreeSet<String> = enforcing
                    .iter()
                    .flat_map(|b| b.config.effective_apps())
                    .collect();
                let end = primary.window_end.unwrap_or(now);
                let start = primary.window_start.unwrap_or(now);
                if enforcing.is_empty() {
                    title.set_label("On a break");
                    let back = active
                        .iter()
                        .map(|b| {
                            if b.paused {
                                b.pause_until
                            } else {
                                now + b.pomodoro.map(|p| p.1).unwrap_or(0.0)
                            }
                        })
                        .fold(f64::MAX, f64::min);
                    let until = format_time(back);
                    subtitle
                        .set_label(&format!("Everything is unblocked until {until}. Enjoy it."));
                    ring.set(
                        ((back - now) / 300.0).clamp(0.0, 1.0),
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
                    title.set_label("Focus mode is on");
                    let mut what = vec![];
                    if !sites.is_empty() {
                        what.push(plural(sites.len(), "website", "websites"));
                    }
                    let mut allow_lists = enforcing.iter().filter_map(|b| b.config.allowed_apps());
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
                    if let Some(n) = allowed_count {
                        what.push(crate::util::all_apps_but(n));
                    } else if !apps.is_empty() {
                        what.push(plural(apps.len(), "app", "apps"));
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
                    subtitle.set_label(&format!("Blocking {what_text} until {until}{ui_suffix}"));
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
    ctx.store.subscribe(update);

    crate::pages::page_shell(&content, &header).upcast()
}

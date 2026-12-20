//! "Blocks" page: list of all blocks; the editor is pushed on top.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::LockKind;

use super::BlockListTracker;
use crate::a11y;
use crate::backup;
use crate::dialogs;
use crate::editor;
use crate::starters::StarterSection;
use crate::util::{
    badge, decorative_icon, decorative_lock_icon, dot, focus_listbox, icon_button,
    icon_button_labeled, idle_block_summary, pill, rebuild_listbox, schedule_paused_pill_text,
    set_control_name, set_row_key, text_button, text_button_labeled,
};
use crate::window::Ctx;

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let new_btn = icon_button("list-add-symbolic", "New block");
    {
        let ctx = ctx.clone();
        new_btn.connect_clicked(move |_| editor::open(&ctx, None));
    }
    header.pack_start(&new_btn);
    let export_btn = icon_button("document-save-symbolic", "Export configuration");
    {
        let ctx = ctx.clone();
        export_btn.connect_clicked(move |_| {
            backup::export_dialog(&ctx, true, "deepwork-backup.json");
        });
    }
    let import_btn = icon_button("document-open-symbolic", "Import configuration");
    {
        let ctx = ctx.clone();
        import_btn.connect_clicked(move |_| backup::import_dialog(&ctx));
    }
    header.pack_end(&export_btn);
    header.pack_end(&import_btn);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);
    let group = adw::PreferencesGroup::builder()
        .title("Blocks")
        .description("Each block is a set of websites and apps, with its own schedule and lock.")
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list.add_css_class("boxed-list");
    group.add(&list);
    content.append(&group);

    let empty_icon = gtk::Image::builder()
        .icon_name("dw-shield-symbolic")
        .pixel_size(56)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .css_classes(["dim-label"])
        .build();
    let empty_title = crate::a11y::heading_label("No blocks yet", 1, "title-1");
    empty_title.set_halign(gtk::Align::Center);
    empty_title.set_wrap(true);
    let empty_desc = gtk::Label::builder()
        .label("Create a block, add the websites and apps that distract you, then start it or give it a schedule.")
        .justify(gtk::Justification::Center)
        .wrap(true)
        .max_width_chars(56)
        .css_classes(["muted-text"])
        .build();
    let empty_btn = gtk::Button::builder()
        .label("New Block")
        .halign(gtk::Align::Center)
        .margin_top(6)
        .build();
    empty_btn.add_css_class("pill");
    empty_btn.add_css_class("suggested-action");
    {
        let ctx = ctx.clone();
        empty_btn.connect_clicked(move |_| editor::open(&ctx, None));
    }
    let empty = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .halign(gtk::Align::Center)
        .margin_top(16)
        .margin_bottom(4)
        .build();
    empty.append(&empty_icon);
    empty.append(&empty_title);
    empty.append(&empty_desc);
    empty.append(&empty_btn);
    content.append(&empty);

    let starters = StarterSection::new(ctx);
    content.append(starters.widget());

    struct BlocksRowKey {
        id: String,
        active: bool,
        settings_locked: bool,
        badge: (&'static str, &'static str),
        schedule_paused_until_sec: i64,
        next_sched_start_sec: Option<i64>,
    }
    let tracker = Rc::new(RefCell::new(BlockListTracker::<BlocksRowKey>::default()));
    let update = {
        let ctx = ctx.clone();
        let list = list.clone();
        let empty_btn = empty_btn.clone();
        let new_btn = new_btn.clone();
        move || {
            let Some(s) = ctx.store.status() else { return };
            let now = deepwork_core::now();
            let paused_sec = |b: &deepwork_core::protocol::BlockStatus| {
                if b.schedule_paused_until > now {
                    b.schedule_paused_until.round() as i64
                } else {
                    0
                }
            };
            let changed = tracker.borrow_mut().changed(
                &s,
                |k, b| {
                    k.id == b.id
                        && k.active == b.active
                        && k.settings_locked == b.settings_locked
                        && k.badge == badge(b)
                        && k.schedule_paused_until_sec == paused_sec(b)
                        && k.next_sched_start_sec == b.next_sched_start.map(|t| t.round() as i64)
                },
                |b| BlocksRowKey {
                    id: b.id.clone(),
                    active: b.active,
                    settings_locked: b.settings_locked,
                    badge: badge(b),
                    schedule_paused_until_sec: paused_sec(b),
                    next_sched_start_sec: b.next_sched_start.map(|t| t.round() as i64),
                },
            );
            if !changed {
                return;
            }
            rebuild_listbox(
                &list,
                &[empty_btn.upcast_ref(), new_btn.upcast_ref()],
                |list| {
                    for b in &s.blocks {
                        let summary = idle_block_summary(b, now);
                        let row = adw::ActionRow::builder()
                            .title(gtk::glib::markup_escape_text(&b.config.name).as_str())
                            .subtitle(gtk::glib::markup_escape_text(&summary).as_str())
                            .activatable(true)
                            .build();
                        set_row_key(&row, &b.id);
                        row.add_prefix(&dot(&b.config.color));
                        if b.config.lock != LockKind::None {
                            row.add_suffix(&decorative_lock_icon(b.config.lock));
                        }
                        let paused_pill = schedule_paused_pill_text(b, now);
                        if !b.active
                            && let Some(ref paused_text) = paused_pill
                        {
                            row.add_suffix(&pill(paused_text, "break"));
                        } else {
                            let (text, class) = badge(b);
                            row.add_suffix(&pill(text, class));
                            if let Some(ref paused_text) = paused_pill {
                                row.add_suffix(&pill(paused_text, "break"));
                            }
                        }
                        if b.config.schedule_enabled && !b.config.schedule.is_empty() {
                            if paused_pill.is_some() {
                                let resume = text_button_labeled(
                                    "Resume schedule",
                                    &["flat"],
                                    &format!("Resume schedule for {}", b.config.name),
                                );
                                set_control_name(&resume, "resume-schedule");
                                {
                                    let (ctx, id) = (ctx.clone(), b.id.clone());
                                    resume.connect_clicked(move |_| {
                                        if let Some(b) = ctx.store.block(&id) {
                                            dialogs::resume_schedule(&ctx, &b);
                                        }
                                    });
                                }
                                row.add_suffix(&resume);
                            } else {
                                let skip = text_button_labeled(
                                    "Skip next",
                                    &["flat"],
                                    &format!("Skip next scheduled window for {}", b.config.name),
                                );
                                set_control_name(&skip, "skip-next");
                                {
                                    let (ctx, id) = (ctx.clone(), b.id.clone());
                                    skip.connect_clicked(move |_| {
                                        if let Some(b) = ctx.store.block(&id) {
                                            dialogs::skip_next_schedule(&ctx, &b);
                                        }
                                    });
                                }
                                row.add_suffix(&skip);

                                let pause = icon_button_labeled(
                                    "media-playback-pause-symbolic",
                                    "Pause schedule",
                                    &format!("Pause schedule for {}", b.config.name),
                                );
                                set_control_name(&pause, "pause-schedule");
                                {
                                    let (ctx, id) = (ctx.clone(), b.id.clone());
                                    pause.connect_clicked(move |_| {
                                        if let Some(b) = ctx.store.block(&id) {
                                            dialogs::pause_schedule(&ctx, &b);
                                        }
                                    });
                                }
                                row.add_suffix(&pause);
                            }
                        }
                        let action = if b.active {
                            let btn = text_button("Add time", &[]);
                            set_control_name(&btn, "add-time");
                            a11y::set_label(&btn, &format!("Add time to {}", b.config.name));
                            btn
                        } else {
                            let btn = text_button("Start", &[]);
                            set_control_name(&btn, "start");
                            a11y::set_label(&btn, &format!("Start {}", b.config.name));
                            btn
                        };
                        {
                            let (ctx, id) = (ctx.clone(), b.id.clone());
                            action.connect_clicked(move |_| {
                                if let Some(b) = ctx.store.block(&id) {
                                    dialogs::start(&ctx, &b, None);
                                }
                            });
                        }
                        row.add_suffix(&action);
                        let duplicate = icon_button_labeled(
                            "edit-copy-symbolic",
                            "Duplicate block",
                            &format!("Duplicate {}", b.config.name),
                        );
                        set_control_name(&duplicate, "duplicate");
                        {
                            let (ctx, id) = (ctx.clone(), b.id.clone());
                            duplicate.connect_clicked(move |_| {
                                if let Some(b) = ctx.store.block(&id) {
                                    editor::open_duplicate(&ctx, &b.config);
                                }
                            });
                        }
                        row.add_suffix(&duplicate);
                        row.add_suffix(&decorative_icon("go-next-symbolic"));
                        let (ctx, id) = (ctx.clone(), b.id.clone());
                        row.connect_activated(move |_| {
                            if let Some(b) = ctx.store.block(&id) {
                                editor::open(&ctx, Some(&b));
                            }
                        });
                        list.append(&row);
                    }
                    group.set_visible(!s.blocks.is_empty());
                    empty.set_visible(s.blocks.is_empty());
                    starters.sync(s.blocks.is_empty(), &ctx.store.capabilities());
                },
            );
        }
    };
    update();
    ctx.store.subscribe_ui(update);

    let shell = crate::pages::page_shell(&content, &header);
    let root = adw::NavigationPage::builder()
        .title("Blocks")
        .tag("list")
        .child(&shell)
        .build();
    ctx.blocks_nav.add(&root);
    {
        let ctx_pop = Rc::downgrade(ctx);
        let list_weak = list.downgrade();
        let empty_weak = empty_btn.downgrade();
        let new_weak = new_btn.downgrade();
        ctx.blocks_nav.connect_popped(move |nav, _| {
            if nav.visible_page().and_then(|p| p.tag()).as_deref() != Some("list") {
                return;
            }
            let nav_weak = nav.downgrade();
            let (ctx_pop, list_weak, empty_weak, new_weak) = (
                ctx_pop.clone(),
                list_weak.clone(),
                empty_weak.clone(),
                new_weak.clone(),
            );
            gtk::glib::idle_add_local_once(move || {
                let (Some(nav), Some(ctx), Some(list), Some(empty_btn), Some(new_btn)) = (
                    nav_weak.upgrade(),
                    ctx_pop.upgrade(),
                    list_weak.upgrade(),
                    empty_weak.upgrade(),
                    new_weak.upgrade(),
                ) else {
                    return;
                };
                if nav.visible_page().and_then(|p| p.tag()).as_deref() != Some("list")
                    || ctx.current_page() != "blocks"
                {
                    return;
                }
                let target = ctx.take_editor_return_target();
                let (block_id, row_index) = target
                    .map(|t| (t.block_id, t.row_index))
                    .unwrap_or((None, 0));
                focus_listbox(
                    &list,
                    block_id.as_deref(),
                    row_index,
                    &[empty_btn.upcast_ref(), new_btn.upcast_ref()],
                );
            });
        });
    }
    ctx.blocks_nav.clone().upcast()
}

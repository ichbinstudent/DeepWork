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
    badge, block_summary, decorative_icon, decorative_lock_icon, dot, focus_listbox, icon_button,
    icon_button_labeled, pill, rebuild_listbox, set_control_name, set_row_key, text_button,
    usage_quota_label,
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
        badge: (&'static str, &'static str),
        usage_label: Option<String>,
    }
    let tracker = Rc::new(RefCell::new(BlockListTracker::<BlocksRowKey>::default()));
    let update = {
        let ctx = ctx.clone();
        let list = list.clone();
        let empty_btn = empty_btn.clone();
        let new_btn = new_btn.clone();
        move || {
            let Some(s) = ctx.store.status() else { return };
            let changed = tracker.borrow_mut().changed(
                &s,
                |k, b| {
                    k.id == b.id
                        && k.active == b.active
                        && k.badge == badge(b)
                        && k.usage_label == usage_quota_label(b)
                },
                |b| BlocksRowKey {
                    id: b.id.clone(),
                    active: b.active,
                    badge: badge(b),
                    usage_label: usage_quota_label(b),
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
                        let mut summary = block_summary(&b.config);
                        if let Some(quota) = usage_quota_label(b) {
                            summary.push_str(&format!(" · {quota}"));
                        }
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
                        let (text, class) = badge(b);
                        row.add_suffix(&pill(text, class));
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

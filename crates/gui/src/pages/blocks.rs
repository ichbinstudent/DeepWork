//! "Blocks" page: list of all blocks; the editor is pushed on top.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::LockKind;

use crate::backup;
use crate::dialogs;
use crate::editor;
use crate::util::{
    badge, block_summary, decorative_icon, decorative_lock_icon, dot, icon_button, pill,
    rebuild_listbox, set_accessible_name, set_control_name, set_row_key, signature, text_button,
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

    let empty_btn = gtk::Button::builder()
        .label("New Block")
        .halign(gtk::Align::Center)
        .build();
    empty_btn.add_css_class("pill");
    empty_btn.add_css_class("suggested-action");
    {
        let ctx = ctx.clone();
        empty_btn.connect_clicked(move |_| editor::open(&ctx, None));
    }
    let empty = adw::StatusPage::builder()
        .icon_name("dw-shield-symbolic")
        .title("No blocks yet")
        .description("Create a block, add the websites and apps that distract you, then start it or give it a schedule.")
        .child(&empty_btn)
        .build();
    content.append(&empty);

    struct BlocksRowKey {
        id: String,
        active: bool,
        badge: (&'static str, &'static str),
    }
    #[derive(Default)]
    struct BlocksSig {
        initialized: bool,
        config_version: u64,
        blocks: Vec<BlocksRowKey>,
        legacy_config_sig: String,
    }
    let sig = Rc::new(RefCell::new(BlocksSig::default()));
    let update = {
        let ctx = ctx.clone();
        move || {
            let Some(s) = ctx.store.status() else { return };
            let legacy_sig = (s.config_version == 0).then(|| {
                signature(
                    &s.blocks
                        .iter()
                        .map(|b| (&b.id, &b.config))
                        .collect::<Vec<_>>(),
                )
            });
            let unchanged =
                {
                    let prev = sig.borrow();
                    prev.initialized
                        && prev.config_version == s.config_version
                        && legacy_sig
                            .as_deref()
                            .is_none_or(|ls| prev.legacy_config_sig == ls)
                        && prev.blocks.len() == s.blocks.len()
                        && prev.blocks.iter().zip(&s.blocks).all(|(k, b)| {
                            k.id == b.id && k.active == b.active && k.badge == badge(b)
                        })
                };
            if unchanged {
                return;
            }
            {
                let mut prev = sig.borrow_mut();
                prev.initialized = true;
                prev.config_version = s.config_version;
                prev.legacy_config_sig = legacy_sig.unwrap_or_default();
                prev.blocks = s
                    .blocks
                    .iter()
                    .map(|b| BlocksRowKey {
                        id: b.id.clone(),
                        active: b.active,
                        badge: badge(b),
                    })
                    .collect();
            }
            rebuild_listbox(
                &list,
                &[empty_btn.upcast_ref(), new_btn.upcast_ref()],
                |list| {
                    for b in &s.blocks {
                        let summary = block_summary(&b.config);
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
                            set_accessible_name(&btn, &format!("Add time to {}", b.config.name));
                            btn
                        } else {
                            let btn = text_button("Start", &[]);
                            set_control_name(&btn, "start");
                            set_accessible_name(&btn, &format!("Start {}", b.config.name));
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
    ctx.blocks_nav.clone().upcast()
}

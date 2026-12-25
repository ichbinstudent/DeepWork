//! Locked-block banner and unlock-and-reopen flow for the block editor.

use gtk::Align;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::{AppMode, BlockConfig, WebsiteMode};
use deepwork_core::protocol::{BlockStatus, UnlockScope};

use super::{Editor, PreservedDraft, open_with_draft_and_return};
use crate::block_actions::is_unlockable_lock;
use crate::dialogs;

pub(super) fn build_locked_banner(
    ed: &Rc<Editor>,
    existing: Option<&BlockStatus>,
    cfg: &BlockConfig,
    locked: bool,
) -> gtk::Revealer {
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
    let message = match existing {
        Some(b) if b.settings_locked && !b.active && b.protected => format!(
            "Protected until {}. {locked_hint}",
            format_time(b.config.protect_until)
        ),
        Some(b) if b.settings_locked && !b.active && b.commitment_locked => {
            match b.next_sched_start {
                Some(start) => format!(
                    "Starts soon ({}) — committed. {locked_hint}",
                    format_time(start)
                ),
                None => format!("Starts soon — committed. {locked_hint}"),
            }
        }
        _ => format!("This block is locked. {locked_hint}"),
    };

    let bar = adw::WrapBox::builder()
        .child_spacing(12)
        .line_spacing(8)
        .hexpand(true)
        .css_classes(["locked-banner-bar"])
        .build();
    let label = gtk::Label::builder()
        .label(&message)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .hexpand(true)
        .valign(Align::Center)
        .build();
    bar.append(&label);

    if let Some(b) = existing.filter(|b| b.settings_locked && is_unlockable_lock(b.config.lock)) {
        let btn = gtk::Button::builder()
            .label("Unlock…")
            .valign(Align::Center)
            .build();
        let (ctx, b, ed_unlock) = (ed.ctx.clone(), b.clone(), ed.clone());
        btn.connect_clicked(move |_| {
            // Reopen the editor so it reflects the unlocked state while keeping
            // unsaved edits.
            let reopen: Rc<dyn Fn()> =
                Rc::new(with!([ctx, id = b.id, ed2 = ed_unlock], move || {
                    let preserved = PreservedDraft {
                        config: ed2.draft.borrow().config.clone(),
                        hooks: ed2.hooks.borrow().clone(),
                        add_site: ed2.add_site.text().to_string(),
                        add_exception: ed2.add_exception.text().to_string(),
                        add_app: ed2.add_app.text().to_string(),
                        add_window_title: ed2.add_window_title.text().to_string(),
                        password: ed2.password.text().to_string(),
                    };
                    let return_target = ctx.take_editor_return_target();
                    ctx.blocks_nav.pop();
                    if let Some(fresh) = ctx.store.block(&id) {
                        open_with_draft_and_return(
                            &ctx,
                            Some(&fresh),
                            Some(preserved),
                            return_target,
                            None,
                        );
                    }
                }));
            dialogs::unlock_then(&ctx, &b, UnlockScope::Settings, reopen);
        });
        bar.append(&btn);
    }

    gtk::Revealer::builder()
        .reveal_child(locked)
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .css_classes(["locked-banner"])
        .child(&bar)
        .build()
}

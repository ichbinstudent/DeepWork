//! Locked-block banner and unlock-and-reopen flow for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::{AppMode, BlockConfig, LockKind, WebsiteMode};
use deepwork_core::protocol::{BlockStatus, UnlockScope};

use super::{Editor, PreservedDraft, open_with_draft_and_return};
use crate::dialogs;

pub(super) fn build_locked_banner(
    ed: &Rc<Editor>,
    existing: Option<&BlockStatus>,
    cfg: &BlockConfig,
    locked: bool,
) -> adw::Banner {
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
        let (ctx, b, ed_unlock) = (ed.ctx.clone(), b.clone(), ed.clone());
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
    banner
}

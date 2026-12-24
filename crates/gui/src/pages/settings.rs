//! "Settings" page: how deep website blocking goes.

mod activity;
mod audio;
mod block_page;
mod browser_protection;
mod display;
mod hardcore;
mod hooks;
mod notifications;
mod save;
mod sections;
mod shortcuts;
mod website_blocking;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use adw::prelude::*;

use crate::a11y;
use crate::window::Ctx;

use activity::ActivitySection;
use audio::AudioSection;
use block_page::BlockPageSection;
use browser_protection::BrowserProtectionSection;
#[cfg(test)]
pub use display::LIMITS;
pub(crate) use display::{browser_protection_display, extension_status_display};
use hardcore::HardcoreSection;
use hooks::HooksSection;
use notifications::NotificationsSection;
pub use sections::limits_group;
use shortcuts::ShortcutsSection;
use website_blocking::WebsiteBlockingSection;

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);

    let heading = a11y::heading_label("Settings", 1, "title-1");
    heading.set_xalign(0.0);
    heading.set_wrap(true);
    heading.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    content.append(&heading);

    let notifications = NotificationsSection::new(ctx);
    let audio = AudioSection::new(ctx);
    let website_blocking = WebsiteBlockingSection::new(ctx, notifications.focus_fallback());
    let browser_protection = BrowserProtectionSection::new();
    let block_page = BlockPageSection::new(ctx);
    let shortcuts = ShortcutsSection::new(ctx);
    let hooks = HooksSection::new(ctx);
    let activity = ActivitySection::new(ctx);
    let hardcore = HardcoreSection::new(vec![
        website_blocking.focus_fallback(),
        notifications.focus_fallback(),
    ]);

    content.append(website_blocking.widget());
    content.append(browser_protection.widget());
    content.append(block_page.widget());
    content.append(notifications.widget());
    content.append(audio.widget());
    content.append(shortcuts.widget());
    content.append(hooks.widget());
    content.append(activity.widget());
    content.append(hardcore.widget());
    content.append(&sections::backup_group(ctx));
    content.append(&limits_group(Some("What can still get through")));
    content.append(&sections::help_group(ctx));

    let update = {
        let ctx = ctx.clone();
        move || {
            let Some(status) = ctx.store.status() else {
                return;
            };
            let caps = ctx.store.capabilities();
            website_blocking.update(&ctx, &status, &caps);
            browser_protection.update(&ctx, &status, &caps);
            block_page.update(&ctx, &status);
            notifications.update(&status);
            shortcuts.update(Some(&status));
            activity.update(&status, &caps);
            hardcore.update(&ctx, &status);
        }
    };
    update();
    ctx.store.subscribe_ui(update);

    crate::pages::page_shell(&content, &header).upcast()
}

//! "Settings" page: how deep website blocking goes.

mod activity;
mod audio;
mod block_page;
mod browser_protection;
mod coach;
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

use crate::util::vbox;
use std::rc::Rc;

use adw::prelude::*;

use crate::window::Ctx;

use activity::ActivitySection;
use audio::AudioSection;
use block_page::BlockPageSection;
use browser_protection::BrowserProtectionSection;
use coach::CoachSection;
#[cfg(test)]
pub use display::LIMITS;
pub(crate) use display::{browser_protection_display, extension_status_display};
use hardcore::HardcoreSection;
use hooks::HooksSection;
use notifications::NotificationsSection;
pub use sections::limits_group;
use shortcuts::ShortcutsSection;
use website_blocking::WebsiteBlockingSection;

fn settings_tab_page(content: &gtk::Box) -> gtk::ScrolledWindow {
    let clamp = adw::Clamp::builder()
        .maximum_size(880)
        .tightening_threshold(600)
        .child(content)
        .margin_top(24)
        .margin_bottom(32)
        .margin_start(16)
        .margin_end(16)
        .build();
    gtk::ScrolledWindow::builder()
        .child(&clamp)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build()
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let notifications = NotificationsSection::new(ctx);
    let audio = AudioSection::new(ctx);
    let activity = ActivitySection::new(ctx);
    let shortcuts = ShortcutsSection::new(ctx);
    let coach = CoachSection::new(ctx);

    let block_page = BlockPageSection::new(ctx);
    let website_blocking = WebsiteBlockingSection::new(ctx, block_page.focus_fallback());
    let browser_protection = BrowserProtectionSection::new();
    let hardcore = HardcoreSection::new(vec![
        website_blocking.focus_fallback(),
        block_page.focus_fallback(),
    ]);

    let hooks = HooksSection::new(ctx);

    let general_box = vbox(24).build();
    append!(
        general_box; notifications.widget(), audio.widget(), activity.widget(), shortcuts.widget(),
        sections::mini_timer_group(), coach.widget()
    );

    let protection_box = vbox(24).build();
    append!(
        protection_box; hardcore.widget(), website_blocking.widget(), browser_protection.widget(),
            block_page.widget()
    );

    let backup_help_box = vbox(24).build();
    append!(backup_help_box; sections::backup_group(ctx), sections::help_group(ctx));

    let advanced_box = vbox(24).build();
    advanced_box.append(hooks.widget());

    let stack = adw::ViewStack::builder()
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    stack.add_titled_with_icon(
        &settings_tab_page(&general_box),
        Some("general"),
        "General",
        "dw-gear-symbolic",
    );
    stack.add_titled_with_icon(
        &settings_tab_page(&protection_box),
        Some("protection"),
        "Protection",
        "security-high-symbolic",
    );
    stack.add_titled_with_icon(
        &settings_tab_page(&backup_help_box),
        Some("backup_help"),
        "Backup & Help",
        "document-save-symbolic",
    );
    stack.add_titled_with_icon(
        &settings_tab_page(&advanced_box),
        Some("advanced"),
        "Advanced",
        "utilities-terminal-symbolic",
    );

    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    let switcher_bar = adw::ViewSwitcherBar::builder()
        .stack(&stack)
        .reveal(false)
        .build();

    ctx.when_narrow(&header, "title-widget", None::<gtk::Widget>);
    ctx.when_narrow(&switcher_bar, "reveal", true);

    ctx.settings_tab.set(with!([stack], move |tab| {
        if stack.child_by_name(tab).is_some() {
            stack.set_visible_child_name(tab);
        }
    }));

    let update = with!([ctx], move || {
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
        coach.update(&status);
        hardcore.update(&ctx, &status);
    });
    update();
    ctx.store.subscribe_ui(update);

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&stack));
    tv.add_bottom_bar(&switcher_bar);
    tv.upcast()
}

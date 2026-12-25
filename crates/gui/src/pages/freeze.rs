//! "Freeze" page: lock the whole computer immediately or on a weekly schedule.

mod hero;
mod immediate;
mod schedule;
mod state;

use std::rc::Rc;

use adw::prelude::*;

use crate::util::{Margins, spawn, vbox};
use crate::window::Ctx;
use hero::HeroSection;
use immediate::ImmediateSection;
use schedule::ScheduleSection;

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let hero = HeroSection::new();
    let immediate = ImmediateSection::new(ctx);
    let schedule = ScheduleSection::new(ctx);
    ctx.skip_next_freeze
        .set(weak!([schedule], |()| spawn(schedule.skip_next())));
    ctx.resume_freeze_schedule
        .set(weak!([schedule], |()| spawn(schedule.restore())));

    let content = vbox(24).margins(18, 18).margin_bottom(28).build();
    append!(content; hero.root, immediate.root, schedule.root);
    let clamp = adw::Clamp::builder()
        .maximum_size(720)
        .child(&content)
        .build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build();

    let update = with!([ctx], move || {
        let Some(status) = ctx.store.status() else {
            return;
        };
        let (now, caps) = (deepwork_core::now(), ctx.store.capabilities());
        let is_frozen = status.frozen_until > now;
        immediate.update(caps.freeze, is_frozen, &widgets![schedule.switch]);
        hero.update(&ctx, &caps, status.frozen_until, now);
        schedule.update(&status, caps.freeze && !is_frozen, now);
    });
    update();
    ctx.store.subscribe_ui(update);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&scrolled));
    view.upcast()
}

#[cfg(test)]
mod tests;

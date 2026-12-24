//! "Freeze" page: lock the whole computer immediately or on a weekly schedule.

mod hero;
mod immediate;
mod schedule;
mod state;

use std::rc::Rc;

use adw::prelude::*;

use crate::window::Ctx;

use hero::HeroSection;
use immediate::ImmediateSection;
use schedule::ScheduleSection;

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let hero = HeroSection::new();
    let immediate = ImmediateSection::new(ctx);
    let schedule = ScheduleSection::new(ctx);
    {
        let (schedule, ctx_weak) = (schedule.clone(), Rc::downgrade(ctx));
        ctx.set_skip_next_freeze(Rc::new(move || {
            if let Some(ctx) = ctx_weak.upgrade() {
                schedule.prompt_skip_next_freeze(&ctx);
            }
        }));
    }
    {
        let (schedule, ctx_weak) = (schedule.clone(), Rc::downgrade(ctx));
        ctx.set_resume_freeze_schedule(Rc::new(move || {
            if let Some(ctx) = ctx_weak.upgrade() {
                schedule.prompt_resume_freeze_schedule(&ctx);
            }
        }));
    }

    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(18)
        .margin_bottom(28)
        .margin_start(18)
        .margin_end(18)
        .build();
    inner.append(&hero.root);
    inner.append(&immediate.root);
    inner.append(&schedule.root);

    let clamp = adw::Clamp::builder()
        .maximum_size(720)
        .child(&inner)
        .build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build();

    let update = {
        let ctx = ctx.clone();
        move || {
            let Some(s) = ctx.store.status() else { return };
            let now = deepwork_core::now();
            let frozen = s.frozen_until > now;
            let caps = ctx.store.capabilities();

            let schedule_fb = schedule.focus_fallback();
            immediate.update(caps.freeze, frozen, &[&schedule_fb]);
            hero.update(&ctx, &caps, s.frozen_until, now);
            schedule.update(&s, caps.freeze, frozen, now);
        }
    };
    update();
    ctx.store.subscribe_ui(update);

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&scrolled));
    tv.upcast()
}

#[cfg(test)]
#[path = "freeze_tests.rs"]
mod tests;

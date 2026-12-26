//! The "Coach" page: the coach introduces itself, asks for a goal, accompanies the
//! session, and remembers what helped.

mod live;
mod settings;
mod setup;
mod start;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::coach::{
    CoachInsights, DEFAULT_INSIGHT_DAYS, PostSessionReview, greeting, live_words,
};
use deepwork_core::format_duration;

use crate::coach::{InsightsSection, Talk, open_latest_review, open_parking_lot_dialog};
use crate::prefs;
use crate::util::{
    WrappingActionRow, action_button_row, set_visible_with_fallback, spawn, text_button, vbox,
};
use crate::window::Ctx;

use live::Live;
use settings::CoachSettings;
use setup::Setup;
use start::StartForm;

/// What the page is about right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Setup,
    Start,
    Live,
}

/// The session before, and what was put aside.
struct Earlier {
    group: adw::PreferencesGroup,
    last: WrappingActionRow,
    carry_on: gtk::Button,
}

impl Earlier {
    fn new(ctx: &Rc<Ctx>) -> Self {
        let last = WrappingActionRow::new("", Some("Last session"), false);
        last.row.set_visible(false);
        let review = text_button("Review", &["flat"]);
        review.connect_clicked(with!([ctx], move |_| open_latest_review(&ctx)));
        let carry_on = text_button("Carry on", &[]);
        append!(last.actions; review, carry_on);
        let (parking, open) = action_button_row(
            "Parking Lot",
            "What you put aside to look at later",
            "Open…",
            &["flat"],
            "Open the Parking Lot",
        );
        open.connect_clicked(with!([ctx], move |_| open_parking_lot_dialog(&ctx)));
        let group = adw::PreferencesGroup::builder()
            .title("From earlier sessions")
            .build();
        group.add(&last.row);
        group.add(&parking);
        Self {
            group,
            last,
            carry_on,
        }
    }

    fn show(&self, review: Option<&PostSessionReview>) {
        self.last.row.set_visible(review.is_some());
        let Some(review) = review else { return };
        self.last.title.set_label(&review.intent);
        self.last.subtitle.set_label(&format!(
            "Last session: {} of focus, {:.0}%",
            format_duration(review.focus_secs as f64),
            review.focus_ratio * 100.0
        ));
        let carry_on = format!("Carry on with {}", review.intent);
        crate::a11y::set_label(&self.carry_on, &carry_on);
    }
}

/// What the service knows about earlier sessions.
#[derive(Default)]
struct Known {
    insights: Option<CoachInsights>,
    last: Option<PostSessionReview>,
}

struct CoachPage {
    ctx: Rc<Ctx>,
    root: gtk::Box,
    talk: Talk,
    setup: Rc<Setup>,
    start: Rc<StartForm>,
    live: Rc<Live>,
    earlier: Earlier,
    insights: InsightsSection,
    settings: CoachSettings,
    was_introduced: Cell<bool>,
    stage: Cell<Option<Stage>>,
    known: RefCell<Known>,
    /// The session that was running when `known` was loaded.
    loaded_with: RefCell<Option<Option<String>>>,
}

impl CoachPage {
    fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let page = Rc::new_cyclic(|page: &std::rc::Weak<Self>| {
            let on_page = |f: fn(&Rc<Self>)| {
                let page = page.clone();
                move || {
                    if let Some(page) = page.upgrade() {
                        f(&page);
                    }
                }
            };
            let setup = Setup::new(ctx, on_page(Self::update), on_page(Self::finish_setup));
            let earlier = Earlier::new(ctx);
            let carry_on = on_page(Self::carry_on);
            earlier.carry_on.connect_clicked(move |_| carry_on());
            Self {
                ctx: ctx.clone(),
                root: vbox(24).build(),
                talk: Talk::new(104, "title-3"),
                setup,
                start: StartForm::new(ctx),
                live: Live::new(ctx),
                earlier,
                insights: InsightsSection::new(),
                settings: CoachSettings::new(ctx, on_page(Self::introduce_again)),
                was_introduced: Cell::new(prefs::load_coach_introduced()),
                stage: Cell::default(),
                known: RefCell::default(),
                loaded_with: RefCell::default(),
            }
        });
        append!(
            page.root; page.talk.widget, page.setup.root, page.live.root, page.start.root,
            page.earlier.group, page.insights.widget, page.settings.widget()
        );
        for side in ["width-request", "height-request"] {
            ctx.compact
                .add_setter(&page.talk.owl.area, side, Some(&64.to_value()));
        }
        ctx.plan_session
            .set(weak!([page], |_: &()| page.plan_session()));
        page.update();
        page.root.connect_map(weak!([page], |_| page.update()));
        ctx.store.subscribe_ui(with!([page], move || page.update()));
        page
    }

    fn finish_setup(self: &Rc<Self>) {
        self.was_introduced.set(true);
        prefs::save_coach_introduced(true);
        self.update();
        self.start.goal.grab_focus();
    }

    fn introduce_again(self: &Rc<Self>) {
        self.was_introduced.set(false);
        self.setup.restart();
        self.setup.next.grab_focus();
    }

    fn carry_on(self: &Rc<Self>) {
        if let Some(last) = &self.known.borrow().last {
            self.start
                .fill_in(&last.intent, last.workflow_tag.as_deref());
        }
    }

    /// Ask for a goal, unless the coach still has to introduce itself or a session runs.
    fn plan_session(&self) {
        if self.stage.get() == Some(Stage::Start) {
            self.start.goal.grab_focus();
        }
    }

    fn update(self: &Rc<Self>) {
        let Some(status) = self.ctx.store.status() else {
            return;
        };
        let now = deepwork_core::now();
        let coach = status.coach.as_ref();
        self.settings.update(&status);
        let stage = if let Some(coach) = coach {
            self.live.update(coach, &status, now);
            self.talk.say(&live_words(coach, now));
            Stage::Live
        } else if self.was_introduced.get() {
            self.start.update(&status);
            let known = self.known.borrow();
            let words = greeting(known.insights.as_ref(), known.last.as_ref(), now);
            self.talk.say(&words);
            Stage::Start
        } else {
            self.setup.update(&status);
            self.talk.say(&self.setup.words());
            Stage::Setup
        };
        self.show_stage(stage);
        let session = coach.map(|coach| coach.session_id.clone());
        if self.root.is_mapped() && self.loaded_with.borrow().as_ref() != Some(&session) {
            self.loaded_with.replace(Some(session));
            self.load();
        }
    }

    fn show_stage(&self, stage: Stage) {
        if self.stage.replace(Some(stage)) == Some(stage) {
            return;
        }
        let first: &gtk::Widget = match stage {
            Stage::Setup => self.setup.next.upcast_ref(),
            Stage::Start => self.start.goal.upcast_ref(),
            Stage::Live => self.live.stop.upcast_ref(),
        };
        let parts: [(&gtk::Widget, bool); 6] = [
            (self.setup.root.upcast_ref(), stage == Stage::Setup),
            (self.start.root.upcast_ref(), stage == Stage::Start),
            (self.live.root.upcast_ref(), stage == Stage::Live),
            (self.earlier.group.upcast_ref(), stage == Stage::Start),
            (self.insights.widget.upcast_ref(), self.shows_insights()),
            (self.settings.widget().upcast_ref(), stage != Stage::Setup),
        ];
        // Show before hiding, so that the keyboard focus has somewhere to go.
        for (widget, _) in parts.iter().filter(|(_, is_shown)| *is_shown) {
            widget.set_visible(true);
        }
        for (widget, is_shown) in parts {
            set_visible_with_fallback(widget, is_shown, &[first]);
        }
    }

    fn shows_insights(&self) -> bool {
        self.stage.get() == Some(Stage::Start) && self.insights.has_content()
    }

    /// Ask the service about earlier sessions. Without an answer the coach works, too.
    fn load(self: &Rc<Self>) {
        let store = &self.ctx.store;
        let insights = store.call(|c| c.coach_insights(DEFAULT_INSIGHT_DAYS));
        let last = store.call(|c| c.coach_review(None));
        spawn(with!([page = self], async move {
            let known = Known {
                insights: insights.await.ok(),
                last: last.await.ok().flatten(),
            };
            page.know(known);
        }));
    }

    fn know(self: &Rc<Self>, known: Known) {
        if let Some(insights) = &known.insights {
            self.insights.show(insights);
            self.start.show_insights(insights);
        }
        self.earlier.show(known.last.as_ref());
        self.known.replace(known);
        self.insights.widget.set_visible(self.shows_insights());
        self.update();
    }
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let page = CoachPage::new(ctx);
    crate::pages::page_shell(&page.root, &adw::HeaderBar::new()).upcast()
}

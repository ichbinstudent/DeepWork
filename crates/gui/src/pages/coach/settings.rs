//! The settings on the Coach page: how strict the coach is, whether it understands
//! titles, and what it remembers.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::coach::CoachStrictness;
use deepwork_core::protocol::Status;

use crate::a11y;
use crate::coach::{
    MODEL_SIZE, ModelState, SemanticCoach, confirm_reset, open_rules_dialog, reaction_times,
};
use crate::prefs;
use crate::util::{Debounce, FormError, WrappingActionRow, action_button_row, ignore_wheel};
use crate::window::Ctx;

use super::super::settings::save_settings;

const TITLE: &str = "Strictness";

pub(super) struct CoachSettings {
    group: adw::PreferencesGroup,
    slider: Rc<StrictnessSlider>,
    titles: Rc<SemanticRows>,
}

impl CoachSettings {
    pub(super) fn new(ctx: &Rc<Ctx>, introduce: impl Fn() + 'static) -> Self {
        let slider = StrictnessSlider::new(ctx);
        let titles = SemanticRows::new(ctx, &ctx.semantic);
        let pops_up = adw::SwitchRow::builder()
            .title("Pop up when I have something to say")
            .subtitle(
                "In the small window, which goes again by itself. Otherwise you get a notification",
            )
            .active(prefs::load_coach_pops_up())
            .build();
        pops_up.connect_active_notify(|row| prefs::save_coach_pops_up(row.is_active()));
        let (rules, open_rules) = action_button_row(
            "Learned rules",
            "What I learned from your answers, and your own rules for websites and apps",
            "Open…",
            &[],
            "Open learned rules",
        );
        open_rules.connect_clicked(with!([ctx], move |_| open_rules_dialog(&ctx)));
        let (introduction, show) = action_button_row(
            "Introduction",
            "Go through the first steps again",
            "Show",
            &[],
            "Show the introduction",
        );
        show.connect_clicked(move |_| introduce());
        let (reset, open_reset) = action_button_row(
            "Reset Focus Coach data",
            "Permanently delete sessions, context logs, learned rules, and parked items",
            "Reset…",
            &["destructive-action"],
            "Reset Focus Coach data",
        );
        open_reset.connect_clicked(with!([ctx], move |_| confirm_reset(&ctx)));

        let group = adw::PreferencesGroup::builder()
            .title("How I work")
            .description(
                "Everything I see and learn stays on this computer: sessions, titles, rules, and \
                 parked items.",
            )
            .build();
        for row in widgets![
            slider.row.row,
            slider.error.list_row(),
            pops_up,
            titles.switch,
            titles.model,
            titles.error.list_row(),
            rules,
            introduction,
            reset
        ] {
            group.add(row);
        }
        Self {
            group,
            slider,
            titles,
        }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn update(&self, status: &Status) {
        if !self.slider.changed.get() {
            self.slider.set(status.settings.coach_strictness);
        }
        self.titles.update();
    }
}

/// A slider that saves the level on which it comes to rest.
struct StrictnessSlider {
    ctx: Rc<Ctx>,
    row: WrappingActionRow,
    scale: gtk::Scale,
    error: FormError,
    /// Whether the user's choice still has to be saved.
    changed: Cell<bool>,
    /// While the slider follows the service.
    syncing: Cell<bool>,
    in_flight: Rc<Cell<bool>>,
    save_soon: Debounce,
}

impl StrictnessSlider {
    fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let last = (CoachStrictness::ALL.len() - 1) as f64;
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, last, 1.0);
        scale.set_draw_value(false);
        scale.set_round_digits(0);
        scale.set_increments(1.0, 1.0);
        scale.set_width_request(200);
        for (position, level) in CoachStrictness::ALL.into_iter().enumerate() {
            scale.add_mark(
                position as f64,
                gtk::PositionType::Bottom,
                Some(strictness_name(level)),
            );
        }
        ignore_wheel(&scale);
        a11y::set_label(&scale, TITLE);

        let row = WrappingActionRow::new(TITLE, Some(&summary(CoachStrictness::default())), false);
        row.actions.append(&scale);
        a11y::set_described_by(&scale, &[row.subtitle.upcast_ref()]);

        let slider = Rc::new(Self {
            ctx: ctx.clone(),
            row,
            scale,
            error: FormError::unbound(),
            changed: Cell::new(false),
            syncing: Cell::new(false),
            in_flight: Rc::default(),
            save_soon: Debounce::new(300),
        });
        slider.set(CoachStrictness::default());
        slider.describe();
        slider.scale.connect_value_changed(weak!([slider], |_| {
            slider.describe();
            if !slider.syncing.get() {
                slider.changed.set(true);
                slider.save_later();
            }
        }));
        slider
    }

    fn level(&self) -> CoachStrictness {
        let position = self.scale.value().round() as usize;
        CoachStrictness::ALL[position.min(CoachStrictness::ALL.len() - 1)]
    }

    fn set(&self, level: CoachStrictness) {
        let position = CoachStrictness::ALL.iter().position(|l| *l == level);
        self.syncing.set(true);
        self.scale.set_value(position.unwrap_or_default() as f64);
        self.syncing.set(false);
    }

    fn describe(&self) {
        let level = self.level();
        self.row.subtitle.set_label(&summary(level));
        a11y::set_value_text(&self.scale, strictness_name(level));
    }

    /// The slider passes through "Normal" on its way from one end to the other.
    fn save_later(self: &Rc<Self>) {
        self.save_soon
            .run(with!([slider = self], move || slider.save()));
    }

    fn save(self: &Rc<Self>) {
        let level = self.level();
        // The answer to the request before looks at the slider again.
        if self.in_flight.get() {
            return;
        }
        let saved = self.ctx.store.status().map(|s| s.settings.coach_strictness);
        if saved == Some(level) {
            self.changed.set(false);
            return;
        }
        save_settings(
            &self.ctx,
            &self.in_flight,
            &self.scale,
            &self.error,
            || {},
            move |settings| settings.coach_strictness = level,
            with!([slider = self], move |_, status| {
                if slider.level() != level {
                    return slider.save_later();
                }
                slider.changed.set(false);
                if let Some(status) = status {
                    slider.set(status.settings.coach_strictness);
                }
            }),
        );
    }
}

/// Whether titles are compared with the goal, and the language model for it.
pub(super) struct SemanticRows {
    ctx: Rc<Ctx>,
    semantic: Rc<SemanticCoach>,
    /// What the rows show.
    shown: Cell<ModelState>,
    pub(super) switch: adw::SwitchRow,
    pub(super) model: adw::ActionRow,
    /// Downloads the model, cancels that, or deletes the model.
    pub(super) button: gtk::Button,
    pub(super) error: FormError,
}

impl SemanticRows {
    pub(super) fn new(ctx: &Rc<Ctx>, semantic: &Rc<SemanticCoach>) -> Rc<Self> {
        let switch = adw::SwitchRow::builder()
            .title("Understand titles (local AI)")
            .subtitle(
                "I compare window and tab titles with your goal. So I notice distractions that no \
                 list knows, and let videos and pages about your goal pass. Runs only on this \
                 computer, and only during a session.",
            )
            .build();
        let (model, button) = action_button_row("Language model", "", "", &[], "");
        let rows = Rc::new(Self {
            ctx: ctx.clone(),
            semantic: semantic.clone(),
            shown: Cell::new(semantic.model()),
            error: FormError::new(&button),
            switch,
            model,
            button,
        });
        rows.update();
        rows.switch
            .connect_active_notify(with!([semantic], move |switch| {
                if switch.is_active() != semantic.is_on() {
                    semantic.turn(switch.is_active());
                }
            }));
        rows.button
            .connect_clicked(with!([semantic], move |_| match semantic.model() {
                ModelState::Missing => semantic.download(),
                ModelState::Downloading(_) => semantic.cancel_download(),
                ModelState::Installed => semantic.delete_model(),
            }));
        semantic.connect_changed(weak!([rows], || rows.update()));
        rows
    }

    fn update(&self) {
        let semantic = &self.semantic;
        let state = semantic.model();
        self.switch.set_active(semantic.is_on());
        self.switch.set_sensitive(state == ModelState::Installed);
        let megabytes = |bytes: u64| bytes / 1_000_000;
        let size = megabytes(MODEL_SIZE);
        let (summary, action) = match state {
            ModelState::Missing => (
                format!("Needed for this: {size} MB from huggingface.co"),
                "Download",
            ),
            ModelState::Downloading(bytes) => (
                format!("Downloading… {} of {size} MB", megabytes(bytes)),
                "Cancel",
            ),
            ModelState::Installed => (format!("Downloaded, {size} MB"), "Delete"),
        };
        self.model.set_subtitle(&summary);
        self.button.set_label(action);
        a11y::set_label(
            &self.button,
            &match state {
                ModelState::Downloading(_) => "Cancel the download".into(),
                _ => format!("{action} the language model"),
            },
        );
        self.error.show(semantic.error().as_deref());
        let before = self.shown.replace(state);
        if matches!(before, ModelState::Downloading(_)) && state == ModelState::Installed {
            self.ctx.toast("Language model downloaded.");
        }
    }
}

fn summary(level: CoachStrictness) -> String {
    let [hint, question] = reaction_times(level);
    format!("A hint after {hint} on a distraction, a question after {question}")
}

pub(super) const fn strictness_name(level: CoachStrictness) -> &'static str {
    match level {
        CoachStrictness::Lenient => "Lenient",
        CoachStrictness::Normal => "Normal",
        CoachStrictness::Strict => "Strict",
    }
}

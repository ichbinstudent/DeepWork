//! "Adaptive Focus Coach" preference section: how strict it is, and what it keeps.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::coach::CoachStrictness;
use deepwork_core::protocol::Status;

use crate::a11y;
use crate::coach::{reaction_times, settings_group};
use crate::util::{Debounce, FormError, WrappingActionRow, ignore_wheel};
use crate::window::Ctx;

use super::save::save_settings;

const TITLE: &str = "Strictness";

pub(super) struct CoachSection {
    group: adw::PreferencesGroup,
    slider: Rc<StrictnessSlider>,
}

impl CoachSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let slider = StrictnessSlider::new(ctx);
        let error = slider.error.list_row();
        let group = settings_group(ctx, &widgets![slider.row.row, error]);
        Self { group, slider }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn update(&self, status: &Status) {
        if !self.slider.changed.get() {
            self.slider.set(status.settings.coach_strictness);
        }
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
                Some(name(level)),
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
        a11y::set_value_text(&self.scale, name(level));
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

fn summary(level: CoachStrictness) -> String {
    let [hint, question] = reaction_times(level);
    format!("A hint after {hint} on a distraction, a question after {question}")
}

const fn name(level: CoachStrictness) -> &'static str {
    match level {
        CoachStrictness::Lenient => "Lenient",
        CoachStrictness::Normal => "Normal",
        CoachStrictness::Strict => "Strict",
    }
}

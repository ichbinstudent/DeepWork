//! The form for a new session: the goal, and if the user wants, more about it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::coach::{
    CoachInsights, CoachSessionSetup, DEFAULT_COACH_DURATION_MINUTES, MAX_INTENT_CHARS,
    MAX_WORKFLOW_TAG_CHARS, WORKFLOW_TAG_PRESETS,
};
use deepwork_core::model::MAX_SESSION_MINUTES;
use deepwork_core::protocol::Status;
use gtk::{AccessibleAnnouncementPriority, AccessibleRole, Align};

use crate::a11y;
use crate::coach::{DurationHint, reaction_times};
use crate::dialogs::big_button;
use crate::util::{
    FormError, WrapToggleGroup, glib_escape, number_row, set_control_name, spawn, start_label,
    vbox, wrap_box, wrap_label,
};
use crate::window::Ctx;

const DURATIONS: [(u32, &str); 4] = [
    (25, "25 min"),
    (45, "45 min"),
    (60, "1 hour"),
    (90, "1.5 hours"),
];

/// A block that can be started along with the session.
struct BlockChoice {
    id: String,
    name: String,
    row: adw::ActionRow,
    check: gtk::CheckButton,
}

pub(super) struct StartForm {
    ctx: Rc<Ctx>,
    pub root: gtk::Box,
    pub goal: adw::EntryRow,
    pub tag: adw::EntryRow,
    kinds: Vec<gtk::ToggleButton>,
    pub duration: adw::SpinRow,
    hint: Rc<DurationHint>,
    options: adw::ExpanderRow,
    blocks: RefCell<Vec<BlockChoice>>,
    reaction: gtk::Label,
    error: FormError,
    is_starting: Cell<bool>,
}

/// A question, and below it what to choose from.
fn question(text: &str, choices: &impl IsA<gtk::Widget>) -> gtk::Box {
    let label = start_label(text).css_classes(["heading"]).build();
    let group = vbox(8).accessible_role(AccessibleRole::Group).build();
    a11y::set_labelled_by(&group, &[label.upcast_ref()]);
    append!(group; label, choices);
    group
}

fn is_same_tag(tag: &str, kind: &str) -> bool {
    tag.trim().eq_ignore_ascii_case(kind)
}

impl StartForm {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let goal = adw::EntryRow::builder()
            .title("Your goal, for example “Write the introduction”")
            .build();
        set_control_name(&goal, "coach-goal");
        let goal_group = adw::PreferencesGroup::new();
        goal_group.add(&goal);

        let tag = adw::EntryRow::builder()
            .title("Tag for this kind of work")
            .build();
        let chips = wrap_box(8, 8).build();
        let kinds: Vec<_> = WORKFLOW_TAG_PRESETS
            .iter()
            .map(|kind| {
                let chip = gtk::ToggleButton::builder().label(*kind);
                let chip = chip.css_classes(["pill"]).build();
                chips.append(&chip);
                chip
            })
            .collect();

        let duration = number_row(1.0, f64::from(MAX_SESSION_MINUTES), 5.0);
        duration.set_title("Minutes");
        duration.set_value(f64::from(DEFAULT_COACH_DURATION_MINUTES));
        let durations = WrapToggleGroup::new(&DURATIONS);
        durations.widget.set_align(0.0);
        for choices in [&chips, &durations.widget] {
            choices.add_css_class("coach-chips");
        }
        durations.set_active(Some(DEFAULT_COACH_DURATION_MINUTES));

        let hint = DurationHint::new(&tag, &duration);
        let hint_group = adw::PreferencesGroup::new();
        hint_group.add(&hint.row);
        let is_hinting = hint.row.bind_property("visible", &hint_group, "visible");
        is_hinting.sync_create().build();

        let options = adw::ExpanderRow::builder()
            .title("More options")
            .subtitle("Your own tag, another duration, or blocks to start along")
            .build();
        options.add_row(&tag);
        options.add_row(&duration);
        let options_group = adw::PreferencesGroup::new();
        options_group.add(&options);

        let start = big_button("Start session", "suggested-action");
        let error = FormError::unbound();
        let reaction = wrap_label("")
            .justify(gtk::Justification::Center)
            .halign(Align::Center)
            .xalign(0.5)
            .css_classes(["caption", "muted-text"])
            .build();
        let end = vbox(8).build();
        append!(end; error.widget(), start, reaction);

        let root = vbox(20).build();
        append!(
            root; goal_group, question("What kind of work is it?", &chips),
            question("For how long?", &durations.widget), hint_group, options_group, end
        );

        let form = Rc::new(Self {
            ctx: ctx.clone(),
            root,
            goal,
            tag,
            kinds,
            duration,
            hint,
            options,
            blocks: RefCell::default(),
            reaction,
            error,
            is_starting: Cell::default(),
        });
        for (chip, kind) in form.kinds.iter().zip(WORKFLOW_TAG_PRESETS) {
            chip.connect_toggled(weak!([form], |chip: &gtk::ToggleButton| {
                let is_chosen = is_same_tag(&form.tag.text(), kind);
                if chip.is_active() && !is_chosen {
                    form.tag.set_text(kind);
                } else if !chip.is_active() && is_chosen {
                    form.tag.set_text("");
                }
            }));
        }
        form.tag.connect_changed(weak!([form], |tag| {
            for (chip, kind) in form.kinds.iter().zip(WORKFLOW_TAG_PRESETS) {
                chip.set_active(is_same_tag(&tag.text(), kind));
            }
        }));
        durations.connect_changed(weak!([form], |minutes| {
            form.duration.set_value(f64::from(minutes));
        }));
        form.duration
            .connect_value_notify(with!([durations], move |duration| {
                durations.set_active(Some(duration.value().round() as u32));
            }));
        form.goal
            .connect_changed(weak!([form], |_| form.error.clear()));
        form.goal
            .connect_entry_activated(weak!([form], |_| form.start()));
        start.connect_clicked(weak!([form], |_| form.start()));
        form
    }

    /// Fill in an earlier goal, to carry on with it.
    pub fn fill_in(&self, goal: &str, tag: Option<&str>) {
        self.goal.set_text(goal);
        self.goal.set_position(-1);
        self.tag.set_text(tag.unwrap_or_default());
        self.goal.grab_focus();
    }

    fn reset(&self) {
        self.goal.set_text("");
        self.tag.set_text("");
    }

    pub fn show_insights(&self, insights: &CoachInsights) {
        self.hint.show(insights.clone());
    }

    pub fn update(&self, status: &Status) {
        let [hint, question] = reaction_times(status.settings.coach_strictness);
        self.reaction.set_label(&format!(
            "After {hint} on a distraction I'll give you a hint, after {question} I'll ask."
        ));
        self.update_blocks(status);
    }

    fn update_blocks(&self, status: &Status) {
        let idle = status.blocks.iter().filter(|block| !block.active);
        let idle: Vec<_> = idle.map(|b| (&b.id, &b.config.name)).collect();
        let shown = self.blocks.borrow();
        if shown
            .iter()
            .map(|b| (&b.id, &b.name))
            .eq(idle.iter().copied())
        {
            return;
        }
        let chosen = self.chosen_blocks(&shown);
        drop(shown);
        for old in self.blocks.take() {
            self.options.remove(&old.row);
        }
        let blocks = idle.into_iter().map(|(id, name)| {
            let check = gtk::CheckButton::builder()
                .valign(Align::Center)
                .active(chosen.contains(id))
                .build();
            let row = adw::ActionRow::builder()
                .title(glib_escape(name))
                .subtitle("Start this block, too")
                .activatable_widget(&check)
                .build();
            row.add_suffix(&check);
            self.options.add_row(&row);
            BlockChoice {
                id: id.clone(),
                name: name.clone(),
                row,
                check,
            }
        });
        self.blocks.replace(blocks.collect());
    }

    fn chosen_blocks(&self, blocks: &[BlockChoice]) -> Vec<String> {
        let chosen = blocks.iter().filter(|block| block.check.is_active());
        chosen.map(|block| block.id.clone()).collect()
    }

    pub fn setup(&self) -> Result<CoachSessionSetup, String> {
        let intent = self.goal.text().trim().to_string();
        let tag = self.tag.text().trim().to_string();
        if intent.is_empty() {
            return Err("Tell me your goal first. A few words are enough.".into());
        }
        if intent.chars().count() > MAX_INTENT_CHARS {
            return Err(format!(
                "Keep your goal below {MAX_INTENT_CHARS} characters."
            ));
        }
        if tag.chars().count() > MAX_WORKFLOW_TAG_CHARS {
            return Err(format!(
                "Keep the tag below {MAX_WORKFLOW_TAG_CHARS} characters."
            ));
        }
        Ok(CoachSessionSetup {
            intent,
            workflow_tag: Some(tag).filter(|tag| !tag.is_empty()),
            duration_minutes: self.duration.value().round().max(1.0) as u32,
            block_ids: self.chosen_blocks(&self.blocks.borrow()),
        })
    }

    pub fn start(self: &Rc<Self>) {
        let setup = match self.setup() {
            Ok(setup) => setup,
            Err(problem) => {
                self.goal.grab_focus();
                return self.error.set(&problem);
            }
        };
        if self.is_starting.replace(true) {
            return;
        }
        self.error.clear();
        spawn(with!([form = self], async move {
            let started = form.ctx.store.run(move |c| c.start_coach_session(setup));
            let started = started.await;
            form.is_starting.set(false);
            match started {
                Ok(status) => {
                    form.reset();
                    form.ctx.announce(
                        &format!("Focus Coach started: {}", status.intent),
                        AccessibleAnnouncementPriority::Medium,
                    );
                }
                Err(e) => form.error.set(&e.to_string()),
            }
        }));
    }
}

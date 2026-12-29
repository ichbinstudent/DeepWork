//! Getting to know the coach: what it does, and three short questions.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::coach::{CoachMood, CoachStrictness, CoachWords};
use deepwork_core::protocol::Status;
use gtk::Align;

use crate::a11y;
use crate::coach::{MODEL_SIZE, ModelState, reaction_times};
use crate::prefs;
use crate::util::{
    FormError, decorative_icon, decorative_image, hbox, set_control_name,
    set_visible_with_fallback, text_button, vbox, wrap_box, wrap_label,
};
use crate::window::Ctx;

use super::super::settings::save_settings;
use super::settings::strictness_name;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Hello,
    Websites,
    Titles,
    Strictness,
}

impl Step {
    const ALL: [Self; 4] = [Self::Hello, Self::Websites, Self::Titles, Self::Strictness];

    const fn name(self) -> &'static str {
        match self {
            Self::Hello => "hello",
            Self::Websites => "websites",
            Self::Titles => "titles",
            Self::Strictness => "strictness",
        }
    }
}

type Handler = Box<dyn Fn()>;

pub(super) struct Setup {
    ctx: Rc<Ctx>,
    pub root: gtk::Box,
    step: Cell<Step>,
    sees_websites: Cell<bool>,
    is_old_extension: Cell<bool>,
    progress: gtk::Label,
    steps: gtk::Stack,
    back: gtk::Button,
    skip: gtk::Button,
    pub next: gtk::Button,
    website_icon: gtk::Image,
    website_row: adw::ActionRow,
    title_row: adw::ActionRow,
    title_bar: gtk::ProgressBar,
    pub title_btn: gtk::Button,
    title_error: FormError,
    levels: Vec<(CoachStrictness, gtk::CheckButton)>,
    level_error: FormError,
    saving: Rc<Cell<bool>>,
    /// While the choice follows the service.
    syncing: Cell<bool>,
    pub stay_in_view: adw::SwitchRow,
    /// The step changed, or what the coach says about it.
    on_change: Handler,
    on_done: Handler,
}

fn rows<'a>(rows: impl IntoIterator<Item = &'a gtk::Widget>) -> gtk::Box {
    let group = adw::PreferencesGroup::new();
    for row in rows {
        group.add(row);
    }
    let page = vbox(0).build();
    page.append(&group);
    page
}

fn promise(icon: &str, title: &str, detail: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).subtitle(detail);
    let row = row.build();
    row.add_prefix(&decorative_icon(icon));
    row
}

impl Setup {
    pub fn new(
        ctx: &Rc<Ctx>,
        on_change: impl Fn() + 'static,
        on_done: impl Fn() + 'static,
    ) -> Rc<Self> {
        let hello = [
            promise(
                "dw-focus-symbolic",
                "You tell me your goal",
                "And how long you want to work on it",
            ),
            promise(
                "dw-owl-symbolic",
                "I look over your shoulder",
                "I see which app or website is in front. Only during a session, and nothing \
                 leaves this computer",
            ),
            promise(
                "dw-coffee-symbolic",
                "I look after you",
                "I speak up when you drift off, give you tips, remind you of breaks, and tell \
                 you afterwards how it went",
            ),
        ];

        let website_row = adw::ActionRow::builder().title("Browser extension").build();
        let website_icon = decorative_image();
        website_row.add_prefix(&website_icon);
        let website_btn = text_button("Set Up", &[]);
        a11y::set_label(&website_btn, "Set up the browser extension");
        website_btn.connect_clicked(with!([ctx], move |_| crate::dialogs::extension_setup(&ctx)));
        website_row.add_suffix(&website_btn);

        let title_row = adw::ActionRow::builder().title("Language model").build();
        let title_bar = gtk::ProgressBar::builder()
            .valign(Align::Center)
            .width_request(80)
            .visible(false)
            .build();
        a11y::set_progress_range(&title_bar, 0.0, 1.0);
        let title_btn = text_button("Download", &[]);
        title_row.add_suffix(&title_bar);
        title_row.add_suffix(&title_btn);
        let title_error = FormError::new(&title_btn);

        let mut levels: Vec<(CoachStrictness, gtk::CheckButton)> = Vec::new();
        let level_rows: Vec<_> = CoachStrictness::ALL
            .into_iter()
            .map(|level| {
                let check = gtk::CheckButton::builder().valign(Align::Center).build();
                check.set_group(levels.first().map(|(_, first)| first));
                let [hint, question] = reaction_times(level);
                let row = adw::ActionRow::builder()
                    .title(strictness_name(level))
                    .subtitle(format!("A hint after {hint}, a question after {question}"))
                    .activatable_widget(&check)
                    .build();
                row.add_prefix(&check);
                levels.push((level, check));
                row
            })
            .collect();
        let level_error = FormError::unbound();
        let stay_in_view = adw::SwitchRow::builder()
            .title("Keep me in view")
            .subtitle(if prefs::load_coach_pops_up() {
                "A small window with the time left, as long as a session runs. Otherwise it only \
                 comes up when I have something to say"
            } else {
                "A small window with the time left and what I have to say, as long as a session \
                 runs"
            })
            .active(true)
            .build();
        let view_group = adw::PreferencesGroup::builder().margin_top(18).build();
        view_group.add(&stay_in_view);

        let steps = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .hhomogeneous(false)
            .vhomogeneous(false)
            .build();
        let hello = rows(hello.iter().map(|row| row.upcast_ref()));
        let websites = rows([website_row.upcast_ref()]);
        let titles = rows([title_row.upcast_ref()]);
        titles.append(title_error.widget());
        let strictness = rows(level_rows.iter().map(|row| row.upcast_ref()));
        append!(strictness; level_error.widget(), view_group);
        for (step, page) in Step::ALL
            .into_iter()
            .zip([hello, websites, titles, strictness])
        {
            steps.add_named(&page, Some(step.name()));
        }

        let progress = wrap_label("")
            .css_classes(["caption", "muted-text"])
            .hexpand(true)
            .valign(Align::Center)
            .build();
        let back = text_button("Back", &["pill", "coach-chip"]);
        let skip = text_button("Not now", &["pill", "coach-chip"]);
        let next = text_button("", &["pill", "coach-chip", "suggested-action"]);
        set_control_name(&next, "coach-setup-next");
        let buttons = hbox(8).halign(Align::End).build();
        append!(buttons; back, skip, next);
        let footer = wrap_box(12, 8).build();
        append!(footer; progress, buttons);
        let root = vbox(18).build();
        append!(root; steps, footer);

        let setup = Rc::new(Self {
            ctx: ctx.clone(),
            root,
            step: Cell::new(Step::Hello),
            sees_websites: Cell::default(),
            is_old_extension: Cell::default(),
            progress,
            steps,
            back,
            skip,
            next,
            website_icon,
            website_row,
            title_row,
            title_bar,
            title_btn,
            title_error,
            levels,
            level_error,
            saving: Rc::default(),
            syncing: Cell::default(),
            stay_in_view,
            on_change: Box::new(on_change),
            on_done: Box::new(on_done),
        });
        setup.next.connect_clicked(weak!([setup], |_| setup.go(1)));
        setup.back.connect_clicked(weak!([setup], |_| setup.go(-1)));
        setup
            .skip
            .connect_clicked(weak!([setup], |_| (setup.on_done)()));
        setup
            .title_btn
            .connect_clicked(with!(
                [semantic = ctx.semantic],
                move |_| match semantic.model() {
                    ModelState::Downloading(_) => semantic.cancel_download(),
                    _ => semantic.download(),
                }
            ));
        ctx.semantic
            .connect_changed(weak!([setup], || setup.update_titles()));
        for (level, check) in &setup.levels {
            let level = *level;
            check.connect_toggled(weak!([setup], |check: &gtk::CheckButton| {
                if check.is_active() && !setup.syncing.get() {
                    setup.save_level(level, check);
                }
            }));
        }
        setup.update_titles();
        setup.show_step();
        setup
    }

    pub fn restart(&self) {
        self.step.set(Step::Hello);
        self.show_step();
    }

    fn go(&self, by: isize) {
        let at = Step::ALL.iter().position(|step| *step == self.step.get());
        let to = at.unwrap_or_default().checked_add_signed(by);
        let Some(step) = to.and_then(|to| Step::ALL.get(to)) else {
            prefs::save_mini_timer_auto_show(self.stay_in_view.is_active());
            return (self.on_done)();
        };
        self.step.set(*step);
        self.show_step();
    }

    fn show_step(&self) {
        let step = self.step.get();
        self.steps.set_visible_child_name(step.name());
        let number = Step::ALL.iter().position(|s| *s == step);
        let number = number.unwrap_or_default();
        self.progress.set_label(&match number {
            0 => "Three short questions, then we can start.".into(),
            n => format!("Step {n} of {}", Step::ALL.len() - 1),
        });
        let is_first = step == Step::Hello;
        set_visible_with_fallback(&self.back, !is_first, &widgets![self.next]);
        set_visible_with_fallback(&self.skip, is_first, &widgets![self.next]);
        self.next.set_label(match step {
            Step::Hello => "Let's go",
            Step::Websites | Step::Titles => "Next",
            Step::Strictness => "Done",
        });
        (self.on_change)();
    }

    /// What the coach says about this step.
    pub fn words(&self) -> CoachWords {
        let say = |mood, line: &str, tip: &str| CoachWords {
            mood,
            line: line.into(),
            tip: Some(tip.into()),
        };
        match self.step.get() {
            Step::Hello => say(
                CoachMood::Happy,
                "Hi! I'm your focus coach.",
                "Whenever you want to get something done, I'll sit next to you and help you stay \
                 with it.",
            ),
            Step::Websites if self.sees_websites.get() => say(
                CoachMood::Happy,
                "I can see your browser. Perfect!",
                "Now I notice when a website leads you away from your goal.",
            ),
            Step::Websites if self.is_old_extension.get() => say(
                CoachMood::Watching,
                "Your browser still has my old extension.",
                "Restart the browser, or update the extension there. Then I can see which website \
                 is in front.",
            ),
            Step::Websites => say(
                CoachMood::Watching,
                "May I see which website is in front?",
                "I need my browser extension for that. Without it I only know your apps, and most \
                 distractions are on the web.",
            ),
            Step::Titles if self.ctx.semantic.is_on() => say(
                CoachMood::Happy,
                "Now I understand what you're reading.",
                "A video about your goal is fine with me. One about cats, not so much.",
            ),
            Step::Titles => say(
                CoachMood::Asking,
                "Shall I understand titles, too?",
                "Then I can tell a tutorial about your goal from a cat video. The language model \
                 for it runs only on this computer.",
            ),
            Step::Strictness => say(
                CoachMood::Watching,
                "How strict do you want me to be?",
                "A quick look at something else is always fine. You can change this at any time.",
            ),
        }
    }

    pub fn update(&self, status: &Status) {
        let extension = &status.extension;
        let is_old = extension.is_too_old_for_coach();
        let sees_websites = extension.connected && !is_old;
        let icon = if sees_websites {
            "security-high-symbolic"
        } else {
            "security-low-symbolic"
        };
        self.website_icon.set_icon_name(Some(icon));
        self.website_row.set_subtitle(&if !extension.connected {
            "Not connected yet. You can also do this later".to_string()
        } else if is_old {
            "An old version is connected".to_string()
        } else if extension.browsers.is_empty() {
            "Connected".to_string()
        } else {
            format!("Connected: {}", extension.browsers.join(", "))
        });
        let before = (
            self.sees_websites.replace(sees_websites),
            self.is_old_extension.replace(is_old),
        );
        if before != (sees_websites, is_old) {
            (self.on_change)();
        }
        if !self.saving.get() {
            self.choose(status.settings.coach_strictness);
        }
    }

    fn update_titles(&self) {
        let semantic = &self.ctx.semantic;
        let state = semantic.model();
        let megabytes = |bytes: u64| bytes / 1_000_000;
        let size = megabytes(MODEL_SIZE);
        let part = match state {
            ModelState::Downloading(bytes) => Some(bytes as f64 / MODEL_SIZE as f64),
            _ => None,
        };
        self.title_row.set_subtitle(&match state {
            ModelState::Missing => format!("One download of {size} MB from huggingface.co"),
            ModelState::Downloading(bytes) => {
                format!("{} of {size} MB. You can go on meanwhile", megabytes(bytes))
            }
            ModelState::Installed if semantic.is_on() => "Ready".into(),
            ModelState::Installed => "Downloaded, but turned off".into(),
        });
        self.title_bar.set_visible(part.is_some());
        if let Some(part) = part {
            self.title_bar.set_fraction(part.clamp(0.0, 1.0));
            let percent = format!("{:.0}%", part * 100.0);
            a11y::set_progress_value(&self.title_bar, "Download", part, &percent);
        }
        let label = match state {
            ModelState::Downloading(_) => "Cancel",
            _ => "Download",
        };
        self.title_btn.set_label(label);
        a11y::set_label(&self.title_btn, &format!("{label}: language model"));
        let is_there = state == ModelState::Installed;
        set_visible_with_fallback(&self.title_btn, !is_there, &widgets![self.next]);
        self.title_error.show(semantic.error().as_deref());
        (self.on_change)();
    }

    fn choose(&self, level: CoachStrictness) {
        self.syncing.set(true);
        for (of, check) in &self.levels {
            check.set_active(*of == level);
        }
        self.syncing.set(false);
    }

    fn save_level(self: &Rc<Self>, level: CoachStrictness, check: &gtk::CheckButton) {
        save_settings(
            &self.ctx,
            &self.saving,
            check,
            &self.level_error,
            || {},
            move |settings| settings.coach_strictness = level,
            with!([setup = self], move |_, status| {
                if let Some(status) = status {
                    setup.choose(status.settings.coach_strictness);
                }
            }),
        );
    }
}

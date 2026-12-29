//! A running session: how it goes, and what the coach noticed.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::coach::{CoachMoment, CoachMood, CoachStatus};
use deepwork_core::protocol::Status;
use deepwork_core::{format_duration, format_time};
use gtk::Align;

use crate::a11y;
use crate::coach::{format_live_summary, mark_as_distraction, show_new_review};
use crate::util::{
    WrappingActionRow, action_button_row, boxed_list, dot, rebuild_listbox, set_control_name,
    set_visible_with_fallback, spawn, text_button, vbox, wrap_box, wrap_label,
};
use crate::window::Ctx;

/// So many of the latest moments are shown at first.
const LATEST: usize = 5;

pub(super) struct Live {
    pub root: gtk::Box,
    goal: gtk::Label,
    left: gtk::Label,
    progress: gtk::ProgressBar,
    summary: gtk::Label,
    pub stop: gtk::Button,
    /// Offers to mark what was last used as a distraction.
    pub mark_row: adw::ActionRow,
    pub mark_btn: gtk::Button,
    /// What the coach can't see, and maybe how to change that.
    pub blind_spot: WrappingActionRow,
    set_up: gtk::Button,
    rows: adw::PreferencesGroup,
    pub log: gtk::ListBox,
    more: gtk::ToggleButton,
    moments: RefCell<Vec<CoachMoment>>,
}

impl Live {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let goal = wrap_label("").css_classes(["title-3"]).build();
        let left = wrap_label("")
            .css_classes(["muted-text", "numeric"])
            .build();
        let progress = gtk::ProgressBar::builder().hexpand(true).build();
        a11y::set_progress_range(&progress, 0.0, 1.0);
        let summary = wrap_label("")
            .hexpand(true)
            .valign(Align::Center)
            .css_classes(["muted-text"])
            .build();
        let stop = text_button("End & Review", &["pill", "coach-chip"]);
        set_control_name(&stop, "coach-stop");
        stop.connect_clicked(with!([ctx], move |_| {
            spawn(with!([ctx], async move {
                if let Some(Some(review)) = ctx.act(|c| c.stop_coach_session()).await {
                    show_new_review(&ctx, &review);
                }
            }));
        }));
        let below = wrap_box(12, 10).build();
        append!(below; summary, stop);
        let card = vbox(10).css_classes(["hero", "active"]).build();
        append!(card; goal, left, progress, below);

        let (mark_row, mark_btn) = action_button_row(
            "",
            "Used last. I don't see it as a distraction",
            "Distracts me",
            &["flat"],
            "",
        );
        mark_row.set_use_markup(false);
        mark_row.set_visible(false);
        mark_btn.connect_clicked(with!([ctx], move |_| {
            let status = ctx.store.status();
            if let Some(coach) = status.as_ref().and_then(|status| status.coach.as_ref()) {
                mark_as_distraction(&ctx, coach);
            }
        }));
        let blind_spot = WrappingActionRow::new("", Some(""), false);
        let set_up = text_button("Set Up", &[]);
        a11y::set_label(&set_up, "Set up the browser extension");
        set_up.connect_clicked(with!([ctx], move |_| crate::dialogs::extension_setup(&ctx)));
        blind_spot.add_action(&set_up);
        let rows = adw::PreferencesGroup::new();
        rows.add(&mark_row);
        rows.add(&blind_spot.row);

        let log = boxed_list("What I noticed");
        let more = gtk::ToggleButton::builder()
            .label("Show all")
            .css_classes(["flat"])
            .valign(Align::Center)
            .build();
        let log_group = adw::PreferencesGroup::builder()
            .title("What I noticed")
            .header_suffix(&more)
            .build();
        log_group.add(&log);

        let root = vbox(24).build();
        append!(root; card, rows, log_group);
        let live = Rc::new(Self {
            root,
            goal,
            left,
            progress,
            summary,
            stop,
            mark_row,
            mark_btn,
            blind_spot,
            set_up,
            rows,
            log,
            more,
            moments: RefCell::default(),
        });
        live.more.connect_toggled(weak!([live], |_| live.list()));
        live
    }

    pub fn update(&self, coach: &CoachStatus, status: &Status, now: f64) {
        self.goal.set_label(&coach.intent);
        let (total, left) = (
            (coach.planned_end_at - coach.started_at).max(1.0),
            (coach.planned_end_at - now).max(0.0),
        );
        let time = format!(
            "{} left, until {}",
            format_duration(left),
            format_time(coach.planned_end_at)
        );
        self.left.set_label(&time);
        let done = (1.0 - left / total).clamp(0.0, 1.0);
        self.progress.set_fraction(done);
        a11y::set_progress_value(&self.progress, "Time in this session", done, &time);
        self.summary.set_label(&format_live_summary(coach));

        let markable = coach.markable_target.as_ref();
        if let Some(target) = markable {
            self.mark_row.set_title(&target.key);
            a11y::set_label(&self.mark_btn, &format!("{} distracts me", target.key));
        }
        let fallback = widgets![self.stop];
        set_visible_with_fallback(&self.mark_row, markable.is_some(), &fallback);

        // It isn't connected while the browser is closed.
        let sees_websites = status.extension.last_seen_secs > 0;
        let is_old = status.extension.is_too_old_for_coach();
        let blind_spot = if !sees_websites {
            Some((
                "I can't see your websites",
                "With the browser extension I know which one is in front.",
            ))
        } else if is_old {
            Some((
                "Your browser still has my old extension",
                "Restart the browser, or reload the extension there. Then I can see your websites.",
            ))
        } else if !coach.desktop_tracking_available {
            Some((
                "I only see your browser here",
                "This desktop doesn't tell me which app is in front.",
            ))
        } else {
            None
        };
        if let Some((title, detail)) = blind_spot {
            self.blind_spot.title.set_label(title);
            self.blind_spot.subtitle.set_label(detail);
            self.blind_spot.subtitle.set_visible(true);
        }
        self.set_up.set_visible(!sees_websites || is_old);
        set_visible_with_fallback(&self.blind_spot.row, blind_spot.is_some(), &fallback);
        self.rows
            .set_visible(markable.is_some() || blind_spot.is_some());

        if *self.moments.borrow() != coach.moments {
            self.moments.replace(coach.moments.clone());
            self.list();
        }
    }

    /// The latest first.
    fn list(&self) {
        let moments = self.moments.borrow();
        self.more.set_visible(moments.len() > LATEST);
        let count = if self.more.is_active() {
            moments.len()
        } else {
            LATEST
        };
        rebuild_listbox(&self.log, &widgets![self.more, self.stop], |list| {
            for moment in moments.iter().rev().take(count) {
                list.append(&moment_row(moment));
            }
        });
    }
}

fn moment_row(moment: &CoachMoment) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&moment.text)
        .build();
    row.add_prefix(&dot(match moment.mood {
        CoachMood::Happy => "green",
        CoachMood::Watching | CoachMood::Asleep => "blue",
        CoachMood::Asking => "yellow",
        CoachMood::Concerned => "orange",
    }));
    let time = gtk::Label::builder()
        .label(format_time(moment.at))
        .css_classes(["numeric", "muted-text"]);
    row.add_suffix(&time.build());
    row
}

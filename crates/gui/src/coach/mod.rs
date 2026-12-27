//! Parts of the Focus Coach that the Coach page (`crate::pages::coach`) and others use:
//! - The coach talking, and its row on the Focus page
//! - Stage 2 Desktop Friction modal (5 Min / Park & Close / Belongs to Task)
//! - Post-Session Review dialog with Parking Lot & `later.md` export
//! - Insights across sessions and the list of learned rules
//! - The language model that rates window titles

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::coach::{
    CoachActionKind, CoachConfig, CoachIntervention, CoachMood, CoachResetScope, CoachSessionSetup,
    CoachStatus, CoachStrictness, CoachVisualState, CoachWords, MAX_PARKING_NOTE_CHARS,
    ParkingItemStatus, ParkingLotItem, PostSessionReview, TargetKind, WORKFLOW_TAG_PRESETS,
    format_parking_lot_markdown, live_words, review_words,
};
use deepwork_core::{format_duration, format_time};
use gtk::{Align, gio};

use crate::a11y;
use crate::dialogs::{dialog_box, dialog_shell_with_footer};
use crate::util::{
    WrappingActionRow, answer, boxed_list, close_if_open, file_dialog, file_name, glib_escape,
    hbox, log_and_format_export_dialog_error, log_and_format_file_save_error, plural,
    present_dialog_with_focus, set_control_name, spawn, text_button, vbox, wrap_box, wrap_label,
    write_file,
};
use crate::widgets::owl::Owl;
use crate::window::Ctx;

mod insights;
mod rules;
pub mod semantic;
mod talk;

pub use insights::{DurationHint, InsightsSection};
pub use rules::{mark_as_distraction, open_rules_dialog};
pub use semantic::{MODEL_SIZE, ModelState, SemanticCoach};
pub use talk::{News, Talk, speech};

/// Format a human-readable badge label and CSS class for [`CoachVisualState`].
pub(crate) fn visual_state_badge(state: CoachVisualState) -> (&'static str, &'static str) {
    match state {
        CoachVisualState::Focused => ("Focused", "active"),
        CoachVisualState::Grace => ("Short detour", "break"),
        CoachVisualState::AmbientDrift => ("Drift detected", "locked"),
        CoachVisualState::HighSwitching => ("High switching", "locked"),
        CoachVisualState::Friction => ("Check-in open", "locked"),
        CoachVisualState::HardBlocked => ("Hard block active", "locked"),
    }
}

/// How a session went so far, such as "#writing · 90% focused · 3 min distracted".
pub fn format_live_summary(coach: &CoachStatus) -> String {
    let active = coach.focus_secs + coach.drift_secs;
    let ratio = if active > 0 {
        ((coach.focus_secs as f64 / active as f64) * 100.0).round() as u32
    } else {
        100
    };
    let mut parts = vec![format!("{ratio}% focused")];
    if coach.drift_secs >= 60 {
        let time = format_duration(coach.drift_secs as f64);
        parts.push(format!("{time} distracted"));
    }
    if let Some(tag) = coach.workflow_tag.as_deref().filter(|t| !t.is_empty()) {
        parts.insert(0, format!("#{tag}"));
    }
    if coach.parked_count > 0 {
        parts.push(format!("{} parked", coach.parked_count));
    }
    parts.join(" · ")
}

/// Optional Focus Coach inputs embedded in existing block-start dialogs.
pub struct OptionalCoachFields {
    pub group: adw::PreferencesGroup,
    intent: adw::EntryRow,
    tag: adw::EntryRow,
}

impl OptionalCoachFields {
    pub fn new() -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Focus Coach (optional)")
            .description(
                "Add a session goal to track context drift and switching while this block runs.",
            )
            .build();
        let intent = adw::EntryRow::builder().title("Session goal").build();
        let tag = adw::EntryRow::builder().title("Workflow tag").build();
        let chips = wrap_box(6, 6).margin_top(6).build();
        for preset in WORKFLOW_TAG_PRESETS {
            let btn = text_button(preset, &["pill", "flat"]);
            btn.connect_clicked(with!([tag], move |_| {
                tag.set_text(preset);
            }));
            chips.append(&btn);
        }
        group.add(&intent);
        group.add(&tag);
        group.add(&chips);
        Self { group, intent, tag }
    }

    /// Build a [`CoachSessionSetup`] if the user entered a non-empty goal.
    pub fn build_setup(
        &self,
        duration_minutes: u32,
        block_ids: Vec<String>,
    ) -> Option<CoachSessionSetup> {
        let intent = self.intent.text().trim().to_string();
        if intent.is_empty() {
            return None;
        }
        let workflow_tag = {
            let t = self.tag.text().trim().to_string();
            (!t.is_empty()).then_some(t)
        };
        Some(CoachSessionSetup {
            intent,
            workflow_tag,
            duration_minutes,
            block_ids,
        })
    }
}

/// The coach's row on the Focus page, which leads to its own page.
pub struct CoachRow {
    pub root: adw::PreferencesGroup,
    owl: Owl,
    title: gtk::Label,
    line: gtk::Label,
    open: gtk::Button,
}

impl CoachRow {
    pub fn new(ctx: &Rc<Ctx>) -> Self {
        let row = WrappingActionRow::new("", Some("…"), false);
        let owl = Owl::new(44);
        row.add_prefix(&owl.area);
        let open = text_button("", &[]);
        set_control_name(&open, "open-coach");
        open.connect_clicked(with!([ctx], move |_| {
            ctx.go("coach");
            ctx.plan_session.call(&());
        }));
        row.add_action(&open);
        let root = adw::PreferencesGroup::new();
        root.add(&row.row);
        Self {
            root,
            owl,
            title: row.title,
            line: row.subtitle,
            open,
        }
    }

    pub fn update(&self, coach: Option<&CoachStatus>, now: f64) {
        let (title, words, open) = match coach {
            Some(coach) => (&coach.intent[..], live_words(coach, now), "Show"),
            None => {
                let words = CoachWords {
                    mood: CoachMood::Happy,
                    line: "Tell me your goal, and I'll help you stay with it.".into(),
                    tip: None,
                };
                ("Your focus coach", words, "Let's go")
            }
        };
        self.owl.set(words.mood);
        self.title.set_label(title);
        self.line.set_label(&words.line);
        self.open.set_label(open);
        a11y::set_label(&self.open, &format!("{open}: Coach"));
    }
}

/// Tracks which Stage 2 intervention ID is currently presented in a desktop modal
/// so polling never opens duplicate dialogs.
#[derive(Default)]
pub struct FrictionPresenter {
    shown_id: RefCell<Option<String>>,
}

impl FrictionPresenter {
    /// Returns true when a new desktop Stage 2 intervention needs the window
    /// presented before [`Self::sync`] opens its modal.
    pub fn needs_present(&self, coach: Option<&CoachStatus>) -> bool {
        let Some(intervention) = coach.and_then(|c| c.pending_intervention.as_ref()) else {
            return false;
        };
        !intervention.in_browser_overlay
            && self.shown_id.borrow().as_deref() != Some(intervention.id.as_str())
    }

    pub fn sync(&self, ctx: &Rc<Ctx>, coach: Option<&CoachStatus>) {
        let Some(intervention) = coach.and_then(|c| c.pending_intervention.as_ref()) else {
            self.shown_id.borrow_mut().take();
            return;
        };
        // Firefox handles browser nudges via its in-page Shadow-DOM overlay.
        if intervention.in_browser_overlay {
            return;
        }
        if self.shown_id.borrow().as_deref() == Some(intervention.id.as_str()) {
            return;
        }
        *self.shown_id.borrow_mut() = Some(intervention.id.clone());
        show_friction_modal(ctx, intervention);
    }
}

/// Show the compact Stage 2 Desktop Friction modal for a desktop app or Chromium tab.
pub fn show_friction_modal(ctx: &Rc<Ctx>, intervention: &CoachIntervention) {
    let content = dialog_box(14);
    let talk = Talk::new(84, "title-4");
    talk.say(&CoachWords {
        mood: CoachMood::Asking,
        line: format!("Does this belong to “{}”?", intervention.session_intent),
        tip: Some(intervention.tip.clone()).filter(|tip| !tip.is_empty()),
    });
    content.append(&talk.widget);

    let detail_text = if intervention.title.is_empty() {
        intervention.display_label.clone()
    } else {
        format!("{} — {}", intervention.display_label, intervention.title)
    };
    let detail = wrap_label(&detail_text).css_classes(["muted-text"]).build();
    content.append(&detail);
    if intervention.by_meaning {
        let why = wrap_label(
            "I noticed it by its title. Your answer only counts for this title, and nothing \
             gets blocked.",
        )
        .css_classes(["muted-text", "caption"])
        .build();
        content.append(&why);
    }

    let note_group = adw::PreferencesGroup::new();
    let note_row = adw::EntryRow::builder()
        .title("Short note for the Parking Lot (optional)")
        .build();
    note_group.add(&note_row);
    content.append(&note_group);

    let snooze_label = format!("Allow {} min", intervention.snooze_minutes.max(1));
    let park_label = match intervention.target_kind {
        TargetKind::Domain => "Park for later & close",
        _ => "Park for later & minimize",
    };

    let snooze_btn = text_button(&snooze_label, &["pill"]);
    let park_btn = text_button(park_label, &["pill", "suggested-action"]);
    let belongs_btn = text_button("Belongs to task", &["pill"]);

    let buttons = vbox(8).build();
    append!(buttons; park_btn, snooze_btn, belongs_btn);

    let dialog = dialog_shell_with_footer("Quick question", 420, &content, &widgets![buttons]);
    let answered = Rc::new(Cell::new(false));
    let id = intervention.id.clone();
    let snooze_mins = intervention.snooze_minutes.max(1);

    snooze_btn.connect_clicked({
        let answered = answered.clone();
        let id = id.clone();
        let ctx = ctx.clone();
        let dialog = dialog.clone();
        move |btn| {
            if answered.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let id = id.clone();
            spawn(with!([ctx, dialog], async move {
                let _ = ctx
                    .act(move |c| {
                        c.coach_action(
                            &id,
                            CoachActionKind::Snooze {
                                minutes: snooze_mins,
                            },
                        )
                    })
                    .await;
                close_if_open(&dialog);
            }));
        }
    });

    park_btn.connect_clicked({
        let answered = answered.clone();
        let note_row = note_row.clone();
        let id = id.clone();
        let ctx = ctx.clone();
        let dialog = dialog.clone();
        move |btn| {
            if answered.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let note = {
                let t: String = note_row
                    .text()
                    .trim()
                    .chars()
                    .take(MAX_PARKING_NOTE_CHARS)
                    .collect();
                (!t.is_empty()).then_some(t)
            };
            let id = id.clone();
            spawn(with!([ctx, dialog], async move {
                let _ = ctx
                    .act(move |c| c.coach_action(&id, CoachActionKind::ParkAndClose { note }))
                    .await;
                close_if_open(&dialog);
            }));
        }
    });

    belongs_btn.connect_clicked({
        let answered = answered.clone();
        let id = id.clone();
        let ctx = ctx.clone();
        let dialog = dialog.clone();
        move |btn| {
            if answered.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let id = id.clone();
            spawn(with!([ctx, dialog], async move {
                let _ = ctx
                    .act(move |c| c.coach_action(&id, CoachActionKind::BelongsToTask))
                    .await;
                close_if_open(&dialog);
            }));
        }
    });

    let id_close = intervention.id.clone();
    dialog.connect_closed(with!([ctx, answered], move |_| {
        if !answered.replace(true) {
            let id = id_close.clone();
            spawn(with!([ctx], async move {
                let _ = ctx
                    .store
                    .run(move |c| c.coach_action(&id, CoachActionKind::Dismiss))
                    .await;
            }));
        }
    }));

    present_dialog_with_focus(&dialog, &ctx.window, Some(&park_btn));
}

/// Fetch and show the latest completed session's Post-Session Review.
pub fn open_latest_review(ctx: &Rc<Ctx>) {
    open_review(ctx, None, show_review_dialog);
}

/// Fetch and show the review of a session that has just ended.
pub fn open_new_review(ctx: &Rc<Ctx>, session_id: Option<String>) {
    open_review(ctx, session_id, show_new_review);
}

thread_local! {
    /// The session whose review opened last by itself.
    static REVIEWED: RefCell<String> = RefCell::default();
}

pub fn was_reviewed(session_id: &str) -> bool {
    REVIEWED.with_borrow(|last| last == session_id)
}

/// Shows the review of a session that has just ended, once: after "End & Review",
/// both the answer and the service's event ask for it.
pub fn show_new_review(ctx: &Rc<Ctx>, review: &PostSessionReview) {
    let id = &review.session_id;
    if REVIEWED.with(|last| last.replace(id.clone())) != *id {
        show_review_dialog(ctx, review);
    }
}

fn open_review(ctx: &Rc<Ctx>, session_id: Option<String>, show: fn(&Rc<Ctx>, &PostSessionReview)) {
    spawn(with!([ctx], async move {
        match ctx.store.call(move |c| c.coach_review(session_id)).await {
            Ok(Some(review)) => show(&ctx, &review),
            Ok(None) => ctx.toast("No completed Focus Coach sessions yet."),
            Err(e) => ctx.toast_failure("Couldn't load review.", &e),
        }
    }));
}

/// Display the compact Post-Session Review (scannable in <= 30 seconds) with Parking Lot.
fn show_review_dialog(ctx: &Rc<Ctx>, review: &PostSessionReview) {
    let content = dialog_box(16);
    let ratio = (review.focus_ratio * 100.0).round() as u32;
    let talk = Talk::new(96, "title-3");
    talk.say(&review_words(review));
    let headline = wrap_label(format!("“{}”: {ratio}% focused", review.intent))
        .css_classes(["heading"])
        .build();
    append!(content; talk.widget, headline);

    let stats_group = adw::PreferencesGroup::builder().title("Overview").build();
    let time_row = adw::ActionRow::builder()
        .title("Your time")
        .subtitle(format!(
            "{} focused · {} distracted · {} away",
            format_duration(review.focus_secs as f64),
            format_duration(review.drift_secs as f64),
            format_duration(review.idle_secs as f64),
        ))
        .build();
    let peak = review.peak_switch_at.map(|at| {
        let per_minute = review.peak_switches_per_min;
        format!(
            ", up to {per_minute:.0} a minute around {}",
            format_time(at)
        )
    });
    let switch_row = adw::ActionRow::builder()
        .title("Switches between windows")
        .subtitle(format!(
            "{}{}",
            review.switch_count,
            peak.unwrap_or_default()
        ))
        .build();
    stats_group.add(&time_row);
    stats_group.add(&switch_row);
    content.append(&stats_group);

    if !review.top_drift_triggers.is_empty() {
        let drift_group = adw::PreferencesGroup::builder()
            .title("What distracted you most")
            .build();
        for t in &review.top_drift_triggers {
            let row = adw::ActionRow::builder()
                .title(glib_escape(&t.target_key))
                .subtitle(glib_escape(&format!(
                    "{} · {}{}",
                    format_duration(t.drift_secs as f64),
                    plural(t.intervention_count as usize, "question", "questions"),
                    if t.by_meaning {
                        " · noticed by its title"
                    } else {
                        ""
                    }
                )))
                .build();
            drift_group.add(&row);
        }
        content.append(&drift_group);
    }

    if !review.parked_items.is_empty() {
        let parking_group = adw::PreferencesGroup::builder()
            .title("Parking Lot")
            .description("What you put aside. Now is a good time for it")
            .build();
        for item in &review.parked_items {
            parking_group.add(&parking_item_row(ctx, item));
        }
        content.append(&parking_group);
    }

    let footer = hbox(8).halign(Align::End).build();
    if !review.parked_items.is_empty() {
        let export_btn = text_button("Export later.md…", &["pill"]);
        let items = review.parked_items.clone();
        let intent = review.intent.clone();
        export_btn.connect_clicked(with!([ctx], move |_| export_parking_markdown(
            &ctx,
            &items,
            Some(&intent)
        )));
        footer.append(&export_btn);
    }
    let done_btn = text_button("Done", &["pill", "suggested-action"]);
    footer.append(&done_btn);

    let dialog = dialog_shell_with_footer("How it went", 500, &content, &widgets![footer]);
    done_btn.connect_clicked(with!([dialog], move |_| {
        dialog.close();
    }));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&done_btn));
}

fn parking_item_row(ctx: &Rc<Ctx>, item: &ParkingLotItem) -> adw::ActionRow {
    let mut subtitle_parts = Vec::new();
    if let Some(loc) = item
        .url
        .as_deref()
        .or(item.domain.as_deref())
        .or(item.app_id.as_deref())
        .filter(|s| !s.is_empty())
    {
        subtitle_parts.push(loc.to_string());
    }
    if !item.note.is_empty() {
        subtitle_parts.push(item.note.clone());
    }
    let row = adw::ActionRow::builder()
        .title(glib_escape(&item.title))
        .subtitle(glib_escape(&subtitle_parts.join(" — ")))
        .build();

    let id = item.id;
    if let Some(url) = item.url.clone().filter(|u| !u.is_empty()) {
        let open_btn = text_button("Open", &["flat"]);
        open_btn.connect_clicked(with!([ctx, url], move |_| {
            gtk::UriLauncher::new(&url).launch(Some(&ctx.window), gio::Cancellable::NONE, |_| {});
            spawn(with!([ctx], async move {
                let _ = ctx
                    .store
                    .call(move |c| c.coach_update_parking_item(id, ParkingItemStatus::Opened))
                    .await;
            }));
        }));
        row.add_suffix(&open_btn);
    }

    let archive_btn = text_button("Archive", &["flat"]);
    let row_weak = row.downgrade();
    archive_btn.connect_clicked(with!([ctx], move |btn| {
        btn.set_sensitive(false);
        let row_weak = row_weak.clone();
        spawn(with!([ctx], async move {
            if ctx
                .act(move |c| c.coach_update_parking_item(id, ParkingItemStatus::Archived))
                .await
                .is_some()
                && let Some(row) = row_weak.upgrade()
            {
                row.set_visible(false);
            }
        }));
    }));
    row.add_suffix(&archive_btn);
    row
}

/// Open the standalone Parking Lot browser dialog (only items from completed sessions).
pub fn open_parking_lot_dialog(ctx: &Rc<Ctx>) {
    spawn(with!([ctx], async move {
        let items = match ctx.store.call(|c| c.coach_parking_lot(false)).await {
            Ok(items) => items,
            Err(e) => {
                ctx.toast_failure("Couldn't load parking lot.", &e);
                return;
            }
        };
        let content = dialog_box(14);
        let list = boxed_list("Parked items");
        if items.is_empty() {
            let empty = adw::ActionRow::builder()
                .title("Parking lot is empty")
                .subtitle(
                    "Items parked during an active session appear here once the session ends.",
                )
                .build();
            list.append(&empty);
        } else {
            for item in &items {
                list.append(&parking_item_row(&ctx, item));
            }
        }
        content.append(&list);

        let footer = hbox(8).halign(Align::End).build();
        if !items.is_empty() {
            let export_btn = text_button("Export later.md…", &["pill"]);
            let items_copy = items.clone();
            export_btn.connect_clicked(with!([ctx], move |_| export_parking_markdown(
                &ctx,
                &items_copy,
                None
            )));
            footer.append(&export_btn);
        }
        let close_btn = text_button("Close", &["pill", "suggested-action"]);
        footer.append(&close_btn);
        let dialog = dialog_shell_with_footer("Parking Lot", 500, &content, &widgets![footer]);
        close_btn.connect_clicked(with!([dialog], move |_| {
            dialog.close();
        }));
        present_dialog_with_focus(&dialog, &ctx.window, Some(&close_btn));
    }));
}

fn export_parking_markdown(ctx: &Rc<Ctx>, items: &[ParkingLotItem], intent: Option<&str>) {
    let md = format_parking_lot_markdown(items, intent);
    let ctx = ctx.clone();
    spawn(async move {
        let dialog = file_dialog(
            "Export Parking Lot",
            "Markdown files",
            &["text/markdown", "*.md"],
        );
        dialog.set_initial_name(Some("later.md"));
        let file = match dialog.save_future(Some(&ctx.window)).await {
            Ok(file) => file,
            Err(e) if e.matches(gtk::DialogError::Dismissed) => return,
            Err(e) => return ctx.toast_error(&log_and_format_export_dialog_error(&e)),
        };
        match write_file(&file, md.into_bytes()).await {
            Ok(()) => ctx.toast(&format!("Saved parking lot to {}", file_name(&file))),
            Err(e) => ctx.toast_error(&log_and_format_file_save_error(&e)),
        }
    });
}

/// How long until the hint and the question, such as "2 min" and "3 min 30 s".
pub fn reaction_times(strictness: CoachStrictness) -> [String; 2] {
    let times = CoachConfig::default().reaction_secs(strictness);
    times.map(|secs| match secs as u64 {
        secs if secs % 60 == 0 => format!("{} min", secs / 60),
        secs => format!("{} min {} s", secs / 60, secs % 60),
    })
}

pub fn confirm_reset(ctx: &Rc<Ctx>) {
    let dialog = adw::AlertDialog::new(
        Some("Reset Focus Coach data?"),
        Some(
            "This permanently deletes all locally recorded Focus Coach sessions, context logs, \
             interventions, learned rules, and parked items from your device. “Logs only” keeps \
             the sessions, rules, and parked items.",
        ),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("events", "Logs only");
    dialog.add_response("all", "Delete everything");
    dialog.set_response_appearance("all", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let chosen = answer(&dialog, &ctx.window, &[]);
    let ctx = ctx.clone();
    spawn(async move {
        let scope = match chosen.await.as_str() {
            "events" => CoachResetScope::EventsOnly,
            "all" => CoachResetScope::All,
            _ => return,
        };
        if ctx.act(move |c| c.coach_reset_data(scope)).await.is_some() {
            ctx.toast("Focus Coach data cleared.");
        }
    });
}

#[cfg(test)]
mod tests;

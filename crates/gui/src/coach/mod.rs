//! Adaptive Focus Coach UI:
//! - Live Focus Coach dashboard card (standalone or linked to blocks)
//! - Start Focus Coach dialog (Intent + Workflow Tag + optional blocks)
//! - Stage 2 Desktop Friction modal (5 Min / Park & Close / Belongs to Task)
//! - Post-Session Review dialog with Parking Lot & `later.md` export
//! - Insights across sessions and the list of learned rules
//! - The language model that rates window titles
//! - Privacy & database reset settings group

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::coach::{
    CoachActionKind, CoachConfig, CoachIntervention, CoachResetScope, CoachSessionSetup,
    CoachStatus, CoachStrictness, CoachVisualState, DEFAULT_COACH_DURATION_MINUTES,
    MAX_INTENT_CHARS, MAX_PARKING_NOTE_CHARS, MAX_WORKFLOW_TAG_CHARS, ParkingItemStatus,
    ParkingLotItem, PostSessionReview, TargetKind, WORKFLOW_TAG_PRESETS,
    format_parking_lot_markdown,
};
use deepwork_core::model::MAX_SESSION_MINUTES;
use deepwork_core::protocol::Capabilities;
use deepwork_core::{format_duration, format_time};
use gtk::{Align, gio};

use crate::a11y;
use crate::dialogs::{big_button, dialog_box, dialog_shell_with_footer};
use crate::util::{
    FormError, action_button_row, answer, boxed_list, file_dialog, file_name, glib_escape, hbox,
    log_and_format_export_dialog_error, log_and_format_file_save_error, number_row, pill, plural,
    present_dialog_with_focus, set_visible_with_fallback, spawn, text_button, vbox, wrap_box,
    wrap_label, write_file,
};
use crate::window::Ctx;

mod insights;
mod rules;
pub mod semantic;

pub use insights::InsightsSection;
pub use semantic::{MODEL_SIZE, ModelState, SemanticCoach};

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

/// Format a concise live summary line for the active Coach card.
pub(crate) fn format_live_summary(coach: &CoachStatus, now: f64) -> String {
    let left = (coach.planned_end_at - now).max(0.0);
    let active = coach.focus_secs + coach.drift_secs;
    let ratio = if active > 0 {
        ((coach.focus_secs as f64 / active as f64) * 100.0).round() as u32
    } else {
        100
    };
    let mut parts = vec![
        format!("{} left", format_duration(left)),
        format!("{ratio}% focus"),
        format!("{:.1} switches/min", coach.switches_per_min),
    ];
    if let Some(tag) = coach.workflow_tag.as_deref().filter(|t| !t.is_empty()) {
        parts.insert(0, format!("#{tag}"));
    }
    if coach.parked_count > 0 {
        parts.push(format!("{} parked", coach.parked_count));
    }
    if let Some(target) = coach.active_target.as_deref() {
        parts.push(format!("now: {target}"));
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

/// Dashboard card displaying either a quick "Start Focus Coach" trigger or live
/// status for the running Focus Coach session.
pub struct CoachCard {
    pub root: adw::PreferencesGroup,
    idle_row: adw::ActionRow,
    start_btn: gtk::Button,
    stop_btn: gtk::Button,
    active_row: adw::ActionRow,
    state_pill: gtk::Label,
    /// Offers to mark what was last used as a distraction.
    mark_row: adw::ActionRow,
    mark_btn: gtk::Button,
    fallback_row: adw::ActionRow,
}

impl CoachCard {
    pub fn new(ctx: &Rc<Ctx>) -> Self {
        let root = adw::PreferencesGroup::builder()
            .title("Adaptive Focus Coach")
            .build();

        let (idle_row, start_btn) = action_button_row(
            "Start a Focus Coach session",
            "Set a session goal to detect drift, high switching, and park distractions locally",
            "Start Coach",
            &["suggested-action"],
            "Start Focus Coach session",
        );
        start_btn.connect_clicked(with!([ctx], move |_| open_start_dialog(&ctx)));

        let parking_btn = text_button("Parking Lot", &["flat"]);
        parking_btn.connect_clicked(with!([ctx], move |_| open_parking_lot_dialog(&ctx)));
        let review_btn = text_button("Last Review", &["flat"]);
        review_btn.connect_clicked(with!([ctx], move |_| open_latest_review(&ctx)));
        let header_actions = hbox(4).build();
        append!(header_actions; review_btn, parking_btn);
        root.set_header_suffix(Some(&header_actions));

        let active_row = adw::ActionRow::new();
        let state_pill = pill("Focused", "active");
        let stop_btn = text_button("End & Review", &["flat", "error"]);
        stop_btn.connect_clicked(with!([ctx], move |_| {
            spawn(with!([ctx], async move {
                if let Some(Some(review)) = ctx.act(|c| c.stop_coach_session()).await {
                    show_new_review(&ctx, &review);
                }
            }));
        }));
        active_row.add_suffix(&state_pill);
        active_row.add_suffix(&stop_btn);
        active_row.set_visible(false);

        let (mark_row, mark_btn) = action_button_row(
            "",
            "Used last, and not seen as a distraction",
            "Distracts me",
            &["flat"],
            "",
        );
        mark_row.set_use_markup(false);
        mark_row.set_visible(false);
        mark_btn.connect_clicked(with!([ctx], move |_| {
            let status = ctx.store.status();
            if let Some(coach) = status.as_ref().and_then(|status| status.coach.as_ref()) {
                rules::mark_as_distraction(&ctx, coach);
            }
        }));

        let fallback_row = adw::ActionRow::builder()
            .title("Browser-only tracking active")
            .subtitle(
                "Desktop window titles aren't available in this session (e.g. Linux Wayland). \
                 The browser companion extension still tracks tabs and drift.",
            )
            .visible(false)
            .build();

        root.add(&idle_row);
        root.add(&active_row);
        root.add(&mark_row);
        root.add(&fallback_row);

        Self {
            root,
            idle_row,
            start_btn,
            stop_btn,
            active_row,
            state_pill,
            mark_row,
            mark_btn,
            fallback_row,
        }
    }

    pub fn update(&self, coach: Option<&CoachStatus>, caps: &Capabilities, now: f64) {
        let markable = coach.and_then(|c| c.markable_target.as_ref());
        if let Some(target) = markable {
            self.mark_row.set_title(&target.key);
            a11y::set_label(&self.mark_btn, &format!("{} distracts me", target.key));
        }
        set_visible_with_fallback(
            &self.mark_row,
            markable.is_some(),
            &widgets![self.stop_btn, self.start_btn],
        );
        match coach {
            Some(c) => {
                self.idle_row.set_visible(false);
                self.active_row.set_visible(true);
                self.active_row.set_title(&glib_escape(&c.intent));
                self.active_row
                    .set_subtitle(&glib_escape(&format_live_summary(c, now)));
                let (label, class) = visual_state_badge(c.visual_state);
                self.state_pill.set_label(label);
                for old in ["active", "break", "locked"] {
                    self.state_pill.remove_css_class(old);
                }
                self.state_pill.add_css_class(class);
                self.fallback_row
                    .set_visible(!c.desktop_tracking_available || !caps.foreground_context);
            }
            None => {
                self.idle_row.set_visible(true);
                self.active_row.set_visible(false);
                self.fallback_row.set_visible(false);
            }
        }
    }
}

/// Open the standalone "Start Focus Coach" dialog (works with or without static blocks).
pub fn open_start_dialog(ctx: &Rc<Ctx>) {
    let content = dialog_box(16);
    let heading = a11y::heading_label("What are you focusing on?", 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let form = adw::PreferencesGroup::new();
    let intent_row = adw::EntryRow::builder()
        .title("Session goal (e.g. Revise the thesis outline)")
        .build();
    let tag_row = adw::EntryRow::builder()
        .title("Workflow tag (optional)")
        .build();
    let duration_row = number_row(1.0, f64::from(MAX_SESSION_MINUTES), 5.0);
    duration_row.set_title("Duration (minutes)");
    duration_row.set_value(f64::from(DEFAULT_COACH_DURATION_MINUTES));
    form.add(&intent_row);
    form.add(&tag_row);
    form.add(&duration_row);
    let hint = insights::DurationHint::new(&tag_row, &duration_row);
    form.add(&hint.row);
    hint.load(ctx);
    content.append(&form);

    let chips = wrap_box(6, 6).build();
    for preset in WORKFLOW_TAG_PRESETS {
        let btn = text_button(preset, &["pill", "flat"]);
        btn.connect_clicked(with!([tag_row], move |_| tag_row.set_text(preset)));
        chips.append(&btn);
    }
    content.append(&chips);

    // Optional link to idle blocks.
    let status = ctx.store.status();
    let idle_blocks: Vec<_> = status
        .as_deref()
        .map(|s| s.blocks.iter().filter(|b| !b.active).cloned().collect())
        .unwrap_or_default();
    let mut block_checks: Vec<(String, gtk::CheckButton)> = Vec::new();
    if !idle_blocks.is_empty() {
        let group = adw::PreferencesGroup::builder()
            .title("Also start blocks (optional)")
            .description("Leave unchecked to run Focus Coach standalone without static blocks.")
            .build();
        for b in &idle_blocks {
            let check = gtk::CheckButton::builder().valign(Align::Center).build();
            let row = adw::ActionRow::builder()
                .title(glib_escape(&b.config.name))
                .activatable_widget(&check)
                .build();
            row.add_suffix(&check);
            group.add(&row);
            block_checks.push((b.id.clone(), check));
        }
        content.append(&group);
    }

    let [hint_after, question_after] =
        reaction_times(status.map_or_else(Default::default, |s| s.settings.coach_strictness));
    let how = wrap_label(format!(
        "Stay on a distracting site or app for {hint_after} and you get a hint, after \
         {question_after} a question. It's only blocked if you carry on after that. Websites \
         need the browser extension.",
    ))
    .css_classes(["muted-text", "caption"])
    .build();
    content.append(&how);

    if !ctx.store.capabilities().foreground_context {
        let note = wrap_label(
            "Note: Desktop window titles are unavailable in this session (e.g. Wayland). \
             Focus Coach will track active browser tabs via the companion extension.",
        )
        .css_classes(["muted-text", "caption"])
        .build();
        content.append(&note);
    }

    let error = FormError::unbound();
    let go = big_button("Start Focus Coach", "suggested-action");
    let dialog =
        dialog_shell_with_footer("Focus Coach", 460, &content, &widgets![error.widget(), go]);
    dialog.set_default_widget(Some(&go));

    let block_checks = Rc::new(block_checks);
    go.connect_clicked(with!(
        [
            ctx,
            dialog,
            intent_row,
            tag_row,
            duration_row,
            block_checks,
            error
        ],
        move |btn| {
            let intent = intent_row.text().trim().to_string();
            if intent.is_empty() {
                error.set("Enter a short session goal first.");
                return;
            }
            if intent.chars().count() > MAX_INTENT_CHARS {
                error.set(&format!(
                    "Session goal must be at most {MAX_INTENT_CHARS} characters."
                ));
                return;
            }
            let tag = {
                let t = tag_row.text().trim().to_string();
                if t.chars().count() > MAX_WORKFLOW_TAG_CHARS {
                    error.set(&format!(
                        "Workflow tag must be at most {MAX_WORKFLOW_TAG_CHARS} characters."
                    ));
                    return;
                }
                (!t.is_empty()).then_some(t)
            };
            error.clear();
            let duration_minutes = duration_row.value().round().max(1.0) as u32;
            let block_ids: Vec<String> = block_checks
                .iter()
                .filter(|(_, c)| c.is_active())
                .map(|(id, _)| id.clone())
                .collect();
            let setup = CoachSessionSetup {
                intent,
                workflow_tag: tag,
                duration_minutes,
                block_ids,
            };
            btn.set_sensitive(false);
            spawn(with!([ctx, dialog, btn, error], async move {
                match ctx.store.run(move |c| c.start_coach_session(setup)).await {
                    Ok(status) => {
                        dialog.close();
                        ctx.toast(&format!("Focus Coach started: {}", status.intent));
                    }
                    Err(e) => {
                        btn.set_sensitive(true);
                        error.set(&e.to_string());
                    }
                }
            }));
        }
    ));

    // `hint` stays as long as the dialog does.
    dialog.connect_closed(move |_| hint.row.set_visible(false));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&intent_row));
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
    let question = format!("Does this belong to “{}”?", intervention.session_intent);
    let heading = a11y::heading_label(&question, 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let detail_text = if intervention.title.is_empty() {
        intervention.display_label.clone()
    } else {
        format!("{} — {}", intervention.display_label, intervention.title)
    };
    let detail = wrap_label(&detail_text).css_classes(["muted-text"]).build();
    content.append(&detail);
    if intervention.by_meaning {
        let why = wrap_label(
            "Noticed by its title. Your answer only counts for this title, and nothing gets \
             blocked.",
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

    let dialog =
        dialog_shell_with_footer("Focus Coach Check-in", 420, &content, &widgets![buttons]);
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
                dialog.close();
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
                dialog.close();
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
                dialog.close();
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
    let headline = format!("{ratio}% focus · “{}”", review.intent);
    let heading = a11y::heading_label(&headline, 2, "title-3");
    heading.set_wrap(true);
    content.append(&heading);

    let stats_group = adw::PreferencesGroup::builder().title("Overview").build();
    let time_row = adw::ActionRow::builder()
        .title("Focus / Drift / Idle")
        .subtitle(glib_escape(&format!(
            "{} focus · {} drift · {} idle",
            format_duration(review.focus_secs as f64),
            format_duration(review.drift_secs as f64),
            format_duration(review.idle_secs as f64),
        )))
        .build();
    let peak_suffix = review
        .peak_switch_at
        .map(|ts| {
            format!(
                " (peak {:.1}/min at {})",
                review.peak_switches_per_min,
                format_time(ts)
            )
        })
        .unwrap_or_default();
    let switch_row = adw::ActionRow::builder()
        .title("Context switches")
        .subtitle(glib_escape(&format!(
            "{}{peak_suffix}",
            review.switch_count
        )))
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
                    plural(t.intervention_count as usize, "check-in", "check-ins"),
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

    let parking_group = adw::PreferencesGroup::builder()
        .title("Parking Lot")
        .description("Tabs and apps parked during the session.")
        .build();
    if review.parked_items.is_empty() {
        let empty = adw::ActionRow::builder()
            .title("No parked distractions")
            .build();
        parking_group.add(&empty);
    } else {
        for item in &review.parked_items {
            parking_group.add(&parking_item_row(ctx, item));
        }
    }
    content.append(&parking_group);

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

    let dialog = dialog_shell_with_footer("Post-Session Review", 500, &content, &widgets![footer]);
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

/// Settings group with how Focus Coach notices distractions, and what it keeps.
pub fn settings_group(ctx: &Rc<Ctx>, detection: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Adaptive Focus Coach")
        .description(
            "All Focus Coach sessions, context logs, learned rules, and parked items are stored \
             strictly locally on your device. No window titles or URLs ever leave your device.",
        )
        .build();
    for row in detection {
        group.add(*row);
    }

    let (parking_row, parking_btn) = action_button_row(
        "Parking Lot",
        "View and export tabs or apps parked during past sessions",
        "Open…",
        &[],
        "Open Parking Lot",
    );
    parking_btn.connect_clicked(with!([ctx], move |_| open_parking_lot_dialog(&ctx)));
    group.add(&parking_row);

    let (rules_row, rules_btn) = action_button_row(
        "Learned rules",
        "What Focus Coach learned from your answers, and your own rules for websites and apps",
        "Open…",
        &[],
        "Open learned rules",
    );
    rules_btn.connect_clicked(with!([ctx], move |_| rules::open_rules_dialog(&ctx)));
    group.add(&rules_row);

    let (reset_row, reset_btn) = action_button_row(
        "Reset Focus Coach data",
        "Permanently delete local Focus Coach sessions, context logs, learned rules, and parking \
         lot items",
        "Reset…",
        &["destructive-action"],
        "Reset Focus Coach data",
    );
    reset_btn.connect_clicked(with!([ctx], move |_| confirm_reset(&ctx)));
    group.add(&reset_row);
    group
}

fn confirm_reset(ctx: &Rc<Ctx>) {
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

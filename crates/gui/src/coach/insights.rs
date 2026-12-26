//! What Focus Coach found out across sessions: a section of the Statistics page,
//! and a suggestion for the length of a new session.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::coach::{
    CoachInsights, DEFAULT_COACH_DURATION_MINUTES, DEFAULT_INSIGHT_DAYS, MIN_INSIGHT_SESSIONS,
    suggest_duration,
};
use gtk::Align;

use crate::a11y;
use crate::util::{
    boxed_list, focus_total, plural, rebuild_listbox, set_visible_with_fallback, spawn,
    text_button, vbox,
};
use crate::window::Ctx;

/// "40m", or that there is usually no distraction.
fn focus_span(secs: Option<u64>) -> String {
    secs.map_or("No distraction".into(), |secs| focus_total(secs as f64))
}

fn value_row(title: &str, subtitle: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .build();
    let value = gtk::Label::builder()
        .label(value)
        .valign(Align::Center)
        .css_classes(["numeric", "muted-text"]);
    row.add_suffix(&value.build());
    row
}

/// A part of the section, hidden without rows.
struct Part {
    group: adw::PreferencesGroup,
    list: gtk::ListBox,
}

impl Part {
    fn new(title: &str) -> Self {
        let group = adw::PreferencesGroup::builder().title(title).build();
        let list = boxed_list(title);
        group.add(&list);
        Self { group, list }
    }

    fn show(&self, rows: Vec<adw::ActionRow>) {
        self.list.set_visible(!rows.is_empty());
        rebuild_listbox(&self.list, &[], |list| {
            rows.iter().for_each(|row| list.append(row));
        });
    }
}

/// The section of the Statistics page. It is hidden before the first session.
pub struct InsightsSection {
    ctx: Rc<Ctx>,
    pub widget: gtk::Box,
    spans: Part,
    entries: Part,
    day_parts: Part,
    /// The session that was running when this was loaded.
    session: RefCell<Option<Option<String>>>,
    /// Counts requests: an answer only matters if there's no newer one.
    request: Cell<u64>,
}

impl InsightsSection {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let [spans, entries, day_parts] = [
            "Focus Coach insights",
            "What distraction starts with",
            "Focus by time of day",
        ]
        .map(Part::new);
        entries.group.set_description(Some(
            "The website or app you went to when you left your task",
        ));
        let widget = vbox(24).visible(false).build();
        append!(widget; spans.group, entries.group, day_parts.group);
        Rc::new(Self {
            ctx: ctx.clone(),
            widget,
            spans,
            entries,
            day_parts,
            session: RefCell::default(),
            request: Cell::default(),
        })
    }

    /// Load the insights at first, and when a session started or ended.
    pub fn sync(self: &Rc<Self>, session_id: Option<&str>) {
        let session = Some(session_id.map(str::to_string));
        if self.session.replace(session.clone()) != session {
            self.refresh();
        }
    }

    pub fn refresh(self: &Rc<Self>) {
        let request = self.request.get() + 1;
        self.request.set(request);
        spawn(with!([this = self], async move {
            let insights = this
                .ctx
                .store
                .call(|c| c.coach_insights(DEFAULT_INSIGHT_DAYS));
            // Without an answer, the rest of the page says what's wrong.
            if let Ok(insights) = insights.await
                && this.request.get() == request
            {
                this.show(&insights);
            }
        }));
    }

    pub(super) fn show(&self, insights: &CoachInsights) {
        let sessions = |count: u32| plural(count as usize, "session", "sessions");
        let (days, counted) = (insights.days, insights.sessions);
        self.widget.set_visible(counted > 0);
        let description = if insights.has_enough_sessions() {
            format!("{} in the last {days} days", sessions(counted))
        } else {
            format!(
                "After {MIN_INSIGHT_SESSIONS} sessions of at least 5 minutes you see here how long \
                 your focus lasts and what breaks it. {counted} so far in the last {days} days.",
            )
        };
        self.spans.group.set_description(Some(&description));

        let mut spans = Vec::new();
        if insights.has_enough_sessions() {
            spans.push(value_row(
                "Focus until the first distraction",
                "Usual time at the computer after the start of a session",
                &focus_span(insights.focus_span_secs),
            ));
            let tags = insights.tags.iter();
            spans.extend(tags.map(|tag| {
                value_row(
                    &format!("#{}", tag.workflow_tag),
                    &sessions(tag.sessions),
                    &focus_span(tag.focus_span_secs),
                )
            }));
        }
        self.spans.show(spans);

        let entries = insights.top_entries.iter().map(|entry| {
            let times = plural(entry.count as usize, "time", "times");
            value_row(&entry.target_key, "", &times)
        });
        self.entries.show(entries.collect());
        self.entries
            .group
            .set_visible(!insights.top_entries.is_empty());

        let parts = insights.day_parts.iter().map(|part| {
            let percent = format!("{:.0}% focus", part.focus_ratio * 100.0);
            value_row(part.part.label(), &sessions(part.sessions), &percent)
        });
        self.day_parts.show(parts.collect());
        self.day_parts
            .group
            .set_visible(!insights.day_parts.is_empty());
    }
}

/// Suggests a shorter session if the focus usually ends before `duration`.
pub(super) struct DurationHint {
    pub row: adw::ActionRow,
    tag: adw::EntryRow,
    duration: adw::SpinRow,
    minutes: Cell<u32>,
    use_it: gtk::Button,
    insights: RefCell<CoachInsights>,
}

impl DurationHint {
    pub fn new(tag: &adw::EntryRow, duration: &adw::SpinRow) -> Rc<Self> {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .visible(false)
            .build();
        let use_it = text_button("", &["suggested-action"]);
        row.add_suffix(&use_it);
        let hint = Rc::new(Self {
            row,
            tag: tag.clone(),
            duration: duration.clone(),
            minutes: Cell::new(DEFAULT_COACH_DURATION_MINUTES),
            use_it,
            insights: RefCell::default(),
        });
        tag.connect_changed(weak!([hint], |_| hint.update()));
        duration.connect_value_notify(weak!([hint], |_| hint.update()));
        hint.use_it.connect_clicked(weak!([hint], |_| {
            hint.duration.set_value(f64::from(hint.minutes.get()));
        }));
        hint
    }

    /// Ask the service what it knows.
    pub fn load(self: &Rc<Self>, ctx: &Ctx) {
        let insights = ctx.store.call(|c| c.coach_insights(DEFAULT_INSIGHT_DAYS));
        spawn(with!([this = self], async move {
            // It's only a suggestion.
            if let Ok(insights) = insights.await {
                this.show(insights);
            }
        }));
    }

    pub fn show(&self, insights: CoachInsights) {
        self.insights.replace(insights);
        self.update();
    }

    fn update(&self) {
        let chosen = self.duration.value().round() as u32;
        let tag = self.tag.text();
        let suggestion = suggest_duration(&self.insights.borrow(), Some(&tag), chosen);
        if let Some(suggestion) = &suggestion {
            let minutes = suggestion.minutes;
            let sessions = match &suggestion.workflow_tag {
                Some(tag) => format!("In #{tag} sessions, your"),
                None => "Your".into(),
            };
            self.row.set_title(&format!(
                "{sessions} focus usually lasts about {minutes} min"
            ));
            self.use_it.set_label(&format!("Use {minutes} min"));
            a11y::set_label(
                &self.use_it,
                &format!("Set the duration to {minutes} minutes"),
            );
            self.minutes.set(minutes);
        }
        set_visible_with_fallback(&self.row, suggestion.is_some(), &widgets![self.duration]);
    }
}

#[cfg(test)]
mod tests;

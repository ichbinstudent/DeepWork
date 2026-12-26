//! `deepworkctl coach ...` commands.

use deepwork_core::coach::{
    ANY_TAG, CoachInsights, CoachResetScope, CoachSessionSetup, CoachStatus, ContextWeight,
    DEFAULT_COACH_DURATION_MINUTES, DEFAULT_INSIGHT_DAYS, MAX_INSIGHT_DAYS, MIN_INSIGHT_SESSIONS,
    PostSessionReview, format_parking_lot_markdown, live_words, review_words,
};
use deepwork_core::model::MAX_SESSION_MINUTES;
use deepwork_core::{format_duration, format_time, now};

use crate::args::{Args, UNTIL, YES, wrong_arguments};
use crate::commands::{Cli, Done, say};
use crate::format::find;

fn format_coach_status(c: &CoachStatus, now: f64) -> String {
    let left = (c.planned_end_at - now).max(0.0);
    let active = c.focus_secs + c.drift_secs;
    let ratio = if active > 0 {
        ((c.focus_secs as f64 / active as f64) * 100.0).round() as u32
    } else {
        100
    };
    let words = live_words(c, now);
    let state = if c.is_away() {
        "Away".into()
    } else {
        format!("{:?}", c.visual_state)
    };
    let mut lines = vec![
        format!("Focus Coach active: “{}”", c.intent),
        format!("  {} {}", words.line, words.tip.unwrap_or_default())
            .trim_end()
            .into(),
        format!(
            "  State: {state} · {} left (until {})",
            format_duration(left),
            format_time(c.planned_end_at)
        ),
        format!(
            "  Focus: {} ({ratio}%) · Drift: {} · Switches: {:.1}/min",
            format_duration(c.focus_secs as f64),
            format_duration(c.drift_secs as f64),
            c.switches_per_min,
        ),
    ];
    if let Some(tag) = &c.workflow_tag {
        lines.push(format!("  Tag: {tag}"));
    }
    if !c.hard_blocked_domains.is_empty() {
        lines.push(format!(
            "  Escalated domains: {}",
            c.hard_blocked_domains.join(", ")
        ));
    }
    if !c.hard_blocked_apps.is_empty() {
        lines.push(format!(
            "  Escalated apps: {}",
            c.hard_blocked_apps.join(", ")
        ));
    }
    if c.parked_count > 0 {
        lines.push(format!(
            "  Parked items: {} (revealed after session ends)",
            c.parked_count
        ));
    }
    if !c.desktop_tracking_available {
        lines.push(
            "  Note: Desktop window tracking unavailable here; using browser extension.".into(),
        );
    }
    lines.join("\n")
}

pub(crate) fn format_review(r: &PostSessionReview) -> String {
    let ratio = (r.focus_ratio * 100.0).round() as u32;
    let words = review_words(r);
    let mut lines = vec![
        format!("Post-Session Review — “{}”", r.intent),
        format!("  {} {}", words.line, words.tip.unwrap_or_default()),
        format!(
            "  Focus: {} ({ratio}%) · Drift: {} · Idle: {}",
            format_duration(r.focus_secs as f64),
            format_duration(r.drift_secs as f64),
            format_duration(r.idle_secs as f64),
        ),
        format!(
            "  Context switches: {} (peak {:.1}/min{})",
            r.switch_count,
            r.peak_switches_per_min,
            r.peak_switch_at
                .map(|ts| format!(" at {}", format_time(ts)))
                .unwrap_or_default(),
        ),
    ];
    if !r.top_drift_triggers.is_empty() {
        lines.push("  Top drift triggers:".into());
        for t in &r.top_drift_triggers {
            let noticed = if t.by_meaning {
                ", noticed by its title"
            } else {
                ""
            };
            lines.push(format!(
                "    - {} ({}, {} interventions{noticed})",
                t.target_key,
                format_duration(t.drift_secs as f64),
                t.intervention_count
            ));
        }
    }
    if !r.parked_items.is_empty() {
        lines.push(format!("  Parking lot ({}):", r.parked_items.len()));
        for item in &r.parked_items {
            let loc = item
                .url
                .as_deref()
                .or(item.domain.as_deref())
                .or(item.app_id.as_deref())
                .unwrap_or("");
            lines.push(format!("    - {} {}", item.title, loc));
        }
    }
    lines.join("\n")
}

fn format_insights(insights: &CoachInsights) -> String {
    let (days, sessions) = (insights.days, insights.sessions);
    if !insights.has_enough_sessions() {
        return format!(
            "Not enough Focus Coach sessions yet: {sessions} of {MIN_INSIGHT_SESSIONS} \
             in the last {days} days (at least 5 minutes each)."
        );
    }
    let span = |secs: Option<u64>| match secs {
        Some(secs) => format!("after {}", format_duration(secs as f64)),
        None => "usually none".into(),
    };
    let mut lines = vec![
        format!("Focus Coach insights: {sessions} sessions in the last {days} days"),
        format!("  First distraction: {}", span(insights.focus_span_secs)),
    ];
    for tag in &insights.tags {
        lines.push(format!(
            "    - {}: {} ({} sessions)",
            tag.workflow_tag,
            span(tag.focus_span_secs),
            tag.sessions
        ));
    }
    if !insights.top_entries.is_empty() {
        lines.push("  Distraction starts with:".into());
        for entry in &insights.top_entries {
            lines.push(format!("    - {} ({}×)", entry.target_key, entry.count));
        }
    }
    if !insights.day_parts.is_empty() {
        lines.push("  Focus by time of day:".into());
        for part in &insights.day_parts {
            lines.push(format!(
                "    - {}: {:.0}% ({} sessions)",
                part.part.label(),
                part.focus_ratio * 100.0,
                part.sessions
            ));
        }
    }
    lines.join("\n")
}

fn format_rule(rule: &ContextWeight, now: f64) -> String {
    let tag = match rule.workflow_tag.as_str() {
        ANY_TAG => "any tag",
        tag => tag,
    };
    format!("{} [{tag}]: {}", rule.target_key, rule.describe(now))
}

impl Cli<'_> {
    pub(crate) fn coach(&mut self, rest: &[&str]) -> Done {
        match rest {
            ["start", args @ ..] => self.coach_start(args),
            ["stop"] => self.coach_stop(),
            ["status", args @ ..] => self.coach_status(args),
            ["review", args @ ..] => self.coach_review(args),
            ["parking", args @ ..] => self.coach_parking(args),
            ["insights", args @ ..] => self.coach_insights(args),
            ["rules", args @ ..] => self.coach_rules(args),
            ["reset", args @ ..] => self.coach_reset(args),
            _ => Err(wrong_arguments("coach").into()),
        }
    }

    fn coach_start(&mut self, rest: &[&str]) -> Done {
        let args = Args::new(
            "coach",
            rest,
            &[
                ("--tag", "a workflow tag (e.g. coding, writing, research)"),
                ("--block", "a block name or id to start alongside the coach"),
                UNTIL,
            ],
        )?;
        let Some((intent, length_args)) = args.rest.split_first() else {
            return Err(wrong_arguments("coach").into());
        };
        let now = now();
        let minutes = if length_args.is_empty() && args.value("--until").is_none() {
            DEFAULT_COACH_DURATION_MINUTES
        } else {
            args.length(length_args)?
                .minutes(now, (MAX_SESSION_MINUTES, "30 days"), None)?
        };
        let mut block_ids = Vec::new();
        let requested_blocks = args.values("--block");
        if !requested_blocks.is_empty() {
            let status = self.client.status()?;
            for key in requested_blocks {
                let found = find(&status.blocks, "block", key, key, |b| {
                    (&b.id, &b.config.name)
                })?;
                block_ids.push(found.id.clone());
            }
        }
        let setup = CoachSessionSetup {
            intent: (*intent).to_string(),
            workflow_tag: args.value("--tag").map(str::to_string),
            duration_minutes: minutes,
            block_ids,
        };
        let status = self.client.start_coach_session(setup)?;
        self.say(format_coach_status(&status, now))
    }

    fn coach_stop(&mut self) -> Done {
        match self.client.stop_coach_session()? {
            Some(review) => self.say(format_review(&review)),
            None => say!(self, "Focus Coach isn't running."),
        }
    }

    fn coach_status(&mut self, rest: &[&str]) -> Done {
        let args = Args::new("coach", rest, &[("--json", "")])?;
        args.exactly::<0>()?;
        let status = self.client.status()?;
        if args.has("--json") {
            return self.say(serde_json::to_string_pretty(&status.coach)?);
        }
        match &status.coach {
            Some(coach) => self.say(format_coach_status(coach, now())),
            None => say!(self, "Focus Coach isn't running."),
        }
    }

    fn coach_review(&mut self, rest: &[&str]) -> Done {
        let args = Args::new(
            "coach",
            rest,
            &[("--session", "a session id"), ("--json", "")],
        )?;
        args.exactly::<0>()?;
        let review = self
            .client
            .coach_review(args.value("--session").map(str::to_string))?;
        if args.has("--json") {
            return self.say(serde_json::to_string_pretty(&review)?);
        }
        match review {
            Some(r) => self.say(format_review(&r)),
            None => say!(self, "No completed Focus Coach sessions yet."),
        }
    }

    fn coach_parking(&mut self, rest: &[&str]) -> Done {
        let args = Args::new(
            "coach",
            rest,
            &[
                ("--all", ""),
                ("--json", ""),
                ("--export", "a Markdown output file path (e.g. later.md)"),
            ],
        )?;
        args.exactly::<0>()?;
        let items = self.client.coach_parking_lot(args.has("--all"))?;
        if let Some(path) = args.value("--export") {
            let md = format_parking_lot_markdown(&items, None);
            std::fs::write(path, md)?;
            return say!(self, "Exported {} parked items to {path}", items.len());
        }
        if args.has("--json") {
            return self.say(serde_json::to_string_pretty(&items)?);
        }
        if items.is_empty() {
            return say!(self, "Parking lot is empty.");
        }
        for item in &items {
            let loc = item
                .url
                .as_deref()
                .or(item.domain.as_deref())
                .or(item.app_id.as_deref())
                .unwrap_or("");
            let note = if item.note.is_empty() {
                String::new()
            } else {
                format!(" — {}", item.note)
            };
            say!(
                self,
                "#{} [{:?}] {} {}{note}",
                item.id,
                item.status,
                item.title,
                loc
            )?;
        }
        Ok(())
    }

    fn coach_insights(&mut self, rest: &[&str]) -> Done {
        let args = Args::new(
            "coach",
            rest,
            &[("--days", "a number of days"), ("--json", "")],
        )?;
        args.exactly::<0>()?;
        let days = match args.value("--days") {
            None => DEFAULT_INSIGHT_DAYS,
            Some(text) => text
                .parse()
                .ok()
                .filter(|days| (1..=MAX_INSIGHT_DAYS).contains(days))
                .ok_or(format!("--days must be from 1 to {MAX_INSIGHT_DAYS}"))?,
        };
        let insights = self.client.coach_insights(days)?;
        if args.has("--json") {
            return self.say(serde_json::to_string_pretty(&insights)?);
        }
        self.say(format_insights(&insights))
    }

    fn coach_rules(&mut self, rest: &[&str]) -> Done {
        let args = Args::new("coach", rest, &[("--json", "")])?;
        args.exactly::<0>()?;
        let rules = self.client.coach_rules()?;
        if args.has("--json") {
            return self.say(serde_json::to_string_pretty(&rules)?);
        }
        if rules.is_empty() {
            return say!(self, "Focus Coach hasn't learned any rules yet.");
        }
        let now = now();
        let lines: Vec<_> = rules.iter().map(|rule| format_rule(rule, now)).collect();
        self.say(lines.join("\n"))
    }

    fn coach_reset(&mut self, rest: &[&str]) -> Done {
        let args = Args::new(
            "coach",
            rest,
            &[("--scope", "all, events, parking, or rules"), YES],
        )?;
        args.exactly::<0>()?;
        let scope = match args.value("--scope").unwrap_or("all") {
            "all" => CoachResetScope::All,
            "events" => CoachResetScope::EventsOnly,
            "parking" => CoachResetScope::ParkingLot,
            "rules" => CoachResetScope::WeightsOnly,
            other => {
                return Err(format!(
                    "unknown --scope “{other}” (use all, events, parking, or rules)"
                )
                .into());
            }
        };
        self.confirm(
            args.has("--yes"),
            "Delete local Focus Coach database records?",
            "reset Focus Coach data",
        )?;
        self.client.coach_reset_data(scope)?;
        say!(self, "Focus Coach data reset.")
    }
}

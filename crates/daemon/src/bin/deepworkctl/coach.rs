//! `deepworkctl coach ...` commands.

use deepwork_core::coach::{
    CoachResetScope, CoachSessionSetup, CoachStatus, DEFAULT_COACH_DURATION_MINUTES,
    PostSessionReview, format_parking_lot_markdown,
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
    let mut lines = vec![
        format!("Focus Coach active: “{}”", c.intent),
        format!(
            "  State: {:?} · {} left (until {})",
            c.visual_state,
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
    let mut lines = vec![
        format!("Post-Session Review — “{}”", r.intent),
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
            lines.push(format!(
                "    - {} ({}, {} interventions)",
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

impl Cli<'_> {
    pub(crate) fn coach(&mut self, rest: &[&str]) -> Done {
        match rest {
            ["start", args @ ..] => self.coach_start(args),
            ["stop"] => self.coach_stop(),
            ["status", args @ ..] => self.coach_status(args),
            ["review", args @ ..] => self.coach_review(args),
            ["parking", args @ ..] => self.coach_parking(args),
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

    fn coach_reset(&mut self, rest: &[&str]) -> Done {
        let args = Args::new(
            "coach",
            rest,
            &[("--scope", "all, events, or parking"), YES],
        )?;
        args.exactly::<0>()?;
        let scope = match args.value("--scope").unwrap_or("all") {
            "all" => CoachResetScope::All,
            "events" => CoachResetScope::EventsOnly,
            "parking" => CoachResetScope::ParkingLot,
            other => {
                return Err(
                    format!("unknown --scope “{other}” (use all, events, or parking)").into(),
                );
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

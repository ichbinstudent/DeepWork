use std::collections::HashSet;

use deepwork_core::model::{
    Block, CompiledSchedule, MAX_WARNING_MINUTES, TimeZone, minute_of_week_in,
};

use super::{Daemon, minutes_text};

const FREEZE_WARNING_ID: &str = "__freeze__";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum WarningKind {
    Schedule,
    BreakEnd,
    FreezeStarting,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct WarningKey {
    pub(super) block_id: String,
    pub(super) kind: WarningKind,
    pub(super) target_sec: i64,
    pub(super) lead_minutes: u32,
}

struct WarningCandidate<'a> {
    block_id: &'a str,
    name: &'a str,
    kind: WarningKind,
    target: f64,
}

impl Daemon {
    pub(super) fn emit_warnings(
        &mut self,
        now: f64,
        clock_jumped: bool,
        zone: &TimeZone,
        mow: f64,
        windows: &[Option<(f64, f64)>],
    ) {
        if self.p.settings.warning_minutes.is_empty() {
            self.sent_warnings.clear();
            return;
        }
        self.prune_sent_warnings(now);

        let mut pending: Vec<DueWarning> = Vec::new();
        for (b, &window) in self.p.blocks.iter().zip(windows) {
            if self.was_enforcing.contains(&b.id) {
                continue;
            }
            let compiled = self.compiled_schedules.get(&b.id);
            let Some((kind, target)) = next_enforcement_start(
                b,
                compiled,
                now,
                zone,
                mow,
                window,
                self.block_blocks_nothing(b),
            ) else {
                continue;
            };
            collect_due_warnings(
                &self.p.settings.warning_minutes,
                &mut self.sent_warnings,
                &mut pending,
                now,
                clock_jumped,
                WarningCandidate {
                    block_id: &b.id,
                    name: &b.config.name,
                    kind,
                    target,
                },
            );
        }
        if !self.was_frozen
            && let Some((target, _)) = self.next_scheduled_freeze_window(now, zone, mow)
        {
            collect_due_warnings(
                &self.p.settings.warning_minutes,
                &mut self.sent_warnings,
                &mut pending,
                now,
                clock_jumped,
                WarningCandidate {
                    block_id: FREEZE_WARNING_ID,
                    name: "Freeze",
                    kind: WarningKind::FreezeStarting,
                    target,
                },
            );
        }
        for DueWarning {
            block_id,
            name,
            kind,
            lead,
        } in pending
        {
            let (title, body) = format_warning_event(&name, kind, lead);
            let (id, name) = match kind {
                WarningKind::FreezeStarting => (None, None),
                WarningKind::Schedule | WarningKind::BreakEnd => (Some(block_id), Some(name)),
            };
            self.push_block_event(now, warning_event_kind(kind), title, body, id, name);
        }
    }

    fn prune_sent_warnings(&mut self, now: f64) {
        if self.sent_warnings.is_empty() {
            return;
        }
        let now_sec = now.round() as i64;
        let blocks = &self.p.blocks;
        let block_counts = &self.block_counts;
        self.sent_warnings.retain(|k| {
            let owner_exists = k.kind == WarningKind::FreezeStarting
                || block_counts.contains_key(&k.block_id)
                || blocks.iter().any(|b| b.id == k.block_id);
            owner_exists
                && k.target_sec > now_sec
                && k.target_sec - now_sec <= k.lead_minutes as i64 * 60 + 60
        });
    }
}

struct DueWarning {
    block_id: String,
    name: String,
    kind: WarningKind,
    lead: u32,
}

fn collect_due_warnings(
    warning_minutes: &[u32],
    sent_warnings: &mut HashSet<WarningKey>,
    pending: &mut Vec<DueWarning>,
    now: f64,
    clock_jumped: bool,
    candidate: WarningCandidate<'_>,
) {
    let remaining = candidate.target - now;
    if remaining <= 0.0 {
        return;
    }
    let target_sec = candidate.target.round() as i64;
    for &lead in warning_minutes {
        if lead == 0 || lead > MAX_WARNING_MINUTES {
            continue;
        }
        let lead_secs = lead as f64 * 60.0;
        if remaining <= lead_secs && remaining > (lead_secs - 60.0).max(0.0) {
            let key = WarningKey {
                block_id: candidate.block_id.to_string(),
                kind: candidate.kind,
                target_sec,
                lead_minutes: lead,
            };
            if sent_warnings.insert(key) && !clock_jumped {
                pending.push(DueWarning {
                    block_id: candidate.block_id.to_string(),
                    name: candidate.name.to_string(),
                    kind: candidate.kind,
                    lead,
                });
            }
        }
    }
}

fn warning_event_kind(kind: WarningKind) -> &'static str {
    match kind {
        WarningKind::Schedule | WarningKind::BreakEnd => "block_warning",
        WarningKind::FreezeStarting => "freeze_warning",
    }
}

fn format_warning_event(name: &str, kind: WarningKind, lead: u32) -> (String, String) {
    let mins = minutes_text(lead);
    match kind {
        WarningKind::Schedule => (
            format!("{name} starts soon"),
            format!("Starting in {mins}. Save your work."),
        ),
        WarningKind::BreakEnd => (
            format!("{name} resumes soon"),
            format!("Break ends in {mins}. Save your work."),
        ),
        WarningKind::FreezeStarting => (
            "Freeze starts soon".into(),
            format!("Screen locks in {mins}. Save your work."),
        ),
    }
}

fn non_manual_window_active(
    b: &Block,
    compiled: Option<&CompiledSchedule>,
    at: f64,
    mow: Option<f64>,
    zone: &TimeZone,
) -> bool {
    match compiled {
        Some(c) => {
            let mow = mow.unwrap_or_else(|| minute_of_week_in(at, zone));
            b.non_manual_window_active_at(at, c, mow, zone)
        }
        None => b.non_manual_window_active_in(at, zone),
    }
}

fn next_unpaused_schedule_start(
    b: &Block,
    compiled: Option<&CompiledSchedule>,
    after: f64,
    mow: Option<f64>,
    zone: &TimeZone,
) -> Option<(WarningKind, f64)> {
    let next = match (compiled, mow) {
        (Some(c), Some(mow)) => b.next_sched_start_at(after, c, mow, zone)?,
        (Some(c), None) => b.next_sched_start_compiled_in(after, c, zone)?,
        (None, _) => b.next_sched_start_in(after, zone)?,
    };
    if b.rt.pause_until > next {
        return None;
    }
    Some((WarningKind::Schedule, next))
}

fn active_window_break_resume(
    b: &Block,
    compiled: Option<&CompiledSchedule>,
    now: f64,
    zone: &TimeZone,
    mow: f64,
    window: (f64, f64),
) -> Option<f64> {
    let (_, window_end) = window;
    let paused = b.paused(now);
    let non_manual_now = non_manual_window_active(b, compiled, now, Some(mow), zone);
    let pomo = b.pomodoro_for_window_scoped(now, Some(window), non_manual_now);
    let pause_end = paused.then_some(b.rt.pause_until);
    let pomo_end = pomo.and_then(|(in_break, secs)| in_break.then_some(now + secs));
    let mut resume_at = match (pause_end, pomo_end) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    if resume_at < window_end {
        let non_manual_resume = non_manual_window_active(b, compiled, resume_at, None, zone);
        if let Some((true, secs)) =
            b.pomodoro_for_window_scoped(resume_at, Some(window), non_manual_resume)
            && secs > 0.0
        {
            resume_at += secs;
        }
    }
    Some(resume_at)
}

fn next_enforcement_start(
    b: &Block,
    compiled: Option<&CompiledSchedule>,
    now: f64,
    zone: &TimeZone,
    mow: f64,
    window: Option<(f64, f64)>,
    blocks_nothing: bool,
) -> Option<(WarningKind, f64)> {
    if blocks_nothing {
        return None;
    }
    let Some(active_window) = window else {
        return next_unpaused_schedule_start(b, compiled, now, Some(mow), zone);
    };
    let resume_at = active_window_break_resume(b, compiled, now, zone, mow, active_window)?;
    let (_, window_end) = active_window;
    if resume_at < window_end {
        return Some((WarningKind::BreakEnd, resume_at));
    }
    next_unpaused_schedule_start(b, compiled, window_end, None, zone)
}

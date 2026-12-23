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
    lead_minutes: u32,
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
        if !self.sent_warnings.is_empty() {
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

        let mut pending: Vec<(String, WarningKind, u32)> = Vec::new();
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
            let remaining = target - now;
            if remaining <= 0.0 {
                continue;
            }
            let target_sec = target.round() as i64;
            for &lead in &self.p.settings.warning_minutes {
                if lead == 0 || lead > MAX_WARNING_MINUTES {
                    continue;
                }
                let lead_secs = lead as f64 * 60.0;
                if remaining <= lead_secs && remaining > (lead_secs - 60.0).max(0.0) {
                    let key = WarningKey {
                        block_id: b.id.clone(),
                        kind,
                        target_sec,
                        lead_minutes: lead,
                    };
                    if self.sent_warnings.insert(key) && !clock_jumped {
                        pending.push((b.config.name.clone(), kind, lead));
                    }
                }
            }
        }
        if !self.was_frozen
            && let Some((target, _)) = self.next_scheduled_freeze_window(now, zone, mow)
        {
            let remaining = target - now;
            if remaining > 0.0 {
                let target_sec = target.round() as i64;
                for &lead in &self.p.settings.warning_minutes {
                    if lead == 0 || lead > MAX_WARNING_MINUTES {
                        continue;
                    }
                    let lead_secs = lead as f64 * 60.0;
                    if remaining <= lead_secs && remaining > (lead_secs - 60.0).max(0.0) {
                        let key = WarningKey {
                            block_id: FREEZE_WARNING_ID.to_string(),
                            kind: WarningKind::FreezeStarting,
                            target_sec,
                            lead_minutes: lead,
                        };
                        if self.sent_warnings.insert(key) && !clock_jumped {
                            pending.push(("Freeze".into(), WarningKind::FreezeStarting, lead));
                        }
                    }
                }
            }
        }
        for (name, kind, lead) in pending {
            let mins = minutes_text(lead);
            let (title, body) = match kind {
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
            };
            self.push_event(now, "block_warning", title, body);
        }
    }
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
    if let Some((_, window_end)) = window {
        let paused = b.paused(now);
        let non_manual_now = match compiled {
            Some(c) => b.non_manual_window_active_at(now, c, mow, zone),
            None => b.non_manual_window_active_in(now, zone),
        };
        let pomo = b.pomodoro_for_window_scoped(now, window, non_manual_now);
        let on_break = paused || pomo.is_some_and(|p| p.0);
        if !on_break {
            return None;
        }
        let pause_end = paused.then_some(b.rt.pause_until);
        let pomo_end = pomo.and_then(|(in_break, secs)| in_break.then_some(now + secs));
        let mut resume_at = match (pause_end, pomo_end) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return None,
        };
        if resume_at < window_end {
            let non_manual_resume = match compiled {
                Some(c) => {
                    let resume_mow = minute_of_week_in(resume_at, zone);
                    b.non_manual_window_active_at(resume_at, c, resume_mow, zone)
                }
                None => b.non_manual_window_active_in(resume_at, zone),
            };
            if let Some((true, secs)) =
                b.pomodoro_for_window_scoped(resume_at, window, non_manual_resume)
                && secs > 0.0
            {
                resume_at += secs;
            }
        }
        if resume_at < window_end {
            return Some((WarningKind::BreakEnd, resume_at));
        }
        let next = match compiled {
            Some(c) => b.next_sched_start_compiled_in(window_end, c, zone)?,
            None => b.next_sched_start_in(window_end, zone)?,
        };
        if b.rt.pause_until > next {
            return None;
        }
        return Some((WarningKind::Schedule, next));
    }
    let next = match compiled {
        Some(c) => b.next_sched_start_at(now, c, mow, zone)?,
        None => b.next_sched_start_in(now, zone)?,
    };
    if b.rt.pause_until > next {
        return None;
    }
    Some((WarningKind::Schedule, next))
}

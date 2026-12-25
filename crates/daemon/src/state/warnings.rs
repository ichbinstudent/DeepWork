use deepwork_core::model::{Block, MAX_WARNING_MINUTES};

use super::breaks::break_resume_time;
use super::{Daemon, minutes_text};

pub(super) const FREEZE_WARNING_ID: &str = "__freeze__";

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

impl Daemon {
    /// How many minutes before something starts to warn.
    pub(super) fn warning_leads(&self) -> Vec<u32> {
        let is_valid = |lead: &u32| (1..=MAX_WARNING_MINUTES).contains(lead);
        let leads = self.p.settings.warning_minutes.iter().copied();
        leads.filter(is_valid).collect()
    }

    /// Warns again even if it did already: when it starts has changed.
    pub(super) fn forget_warnings(&mut self, id: &str, kind: WarningKind) {
        self.sent_warnings
            .retain(|k| k.block_id != id || k.kind != kind);
    }

    pub(super) fn forget_freeze_warnings(&mut self) {
        self.forget_warnings(FREEZE_WARNING_ID, WarningKind::FreezeStarting);
    }

    pub(super) fn emit_warnings(&mut self, now: f64, clock_jumped: bool) {
        let leads = self.warning_leads();
        let blocks = &self.p.blocks;
        let now_sec = now.round() as i64;
        self.sent_warnings.retain(|k| {
            let known =
                k.kind == WarningKind::FreezeStarting || blocks.iter().any(|b| b.id == k.block_id);
            let left = k.target_sec - now_sec;
            known && !leads.is_empty() && left > 0 && left <= k.lead_minutes as i64 * 60 + 60
        });
        let mut starts = Vec::new();
        for b in blocks {
            if !self.was_enforcing.contains(&b.id)
                && !self.blocks_nothing(b)
                && let Some((kind, at)) = next_enforcement_start(b, now)
            {
                starts.push((b.id.clone(), b.config.name.clone(), kind, at));
            }
        }
        if !self.was_frozen
            && let Some((at, _)) = self.next_scheduled_freeze(now)
        {
            let kind = WarningKind::FreezeStarting;
            starts.push((FREEZE_WARNING_ID.into(), "Freeze".into(), kind, at));
        }
        for (id, name, kind, at) in starts {
            for &lead in &leads {
                // Within the minute before that, if the service runs then.
                let left = at - now;
                let secs = lead as f64 * 60.0;
                if left <= 0.0 || left > secs || left <= secs - 60.0 {
                    continue;
                }
                let key = WarningKey {
                    block_id: id.clone(),
                    kind,
                    target_sec: at.round() as i64,
                    lead_minutes: lead,
                };
                if !self.sent_warnings.insert(key) || clock_jumped {
                    continue;
                }
                let (title, what) = match kind {
                    WarningKind::Schedule => (format!("{name} starts soon"), "Starting"),
                    WarningKind::BreakEnd => (format!("{name} resumes soon"), "Break ends"),
                    WarningKind::FreezeStarting => ("Freeze starts soon".into(), "Screen locks"),
                };
                let body = format!("{what} in {}. Save your work.", minutes_text(lead));
                if kind == WarningKind::FreezeStarting {
                    self.push_event(now, "freeze_warning", title, body);
                } else {
                    self.push_block_event(now, "block_warning", title, body, Some((&id, &name)));
                }
            }
        }
    }
}

/// When a block that doesn't block right now does so next.
fn next_enforcement_start(b: &Block, now: f64) -> Option<(WarningKind, f64)> {
    let mut after = now;
    if let Some(window) = b.window(now) {
        let mut resume = break_resume_time(b, now)?;
        // A break taken by hand can end in one of the Pomodoro rhythm.
        if resume < window.1
            && let Some(next) = b.pomodoro_detail_in(resume, window)
            && next.phase.is_break()
        {
            resume += next.seconds_until_switch;
        }
        if resume < window.1 {
            return Some((WarningKind::BreakEnd, resume));
        }
        after = window.1;
    }
    let start = b.next_sched_start(after)?;
    (b.rt.pause_until <= start).then_some((WarningKind::Schedule, start))
}

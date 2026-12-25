use std::collections::BTreeSet;

use deepwork_core::format_time;
use deepwork_core::model::{
    Block, BlockConfig, HARDCORE_BREAK, LockKind, MAX_HARDCORE_SECONDS, WEEK_MINUTES,
    schedule_minutes,
};

use super::{Daemon, R};

impl Daemon {
    /// Until when administrator rights stay away (0: give them back now),
    /// given that hardcore blocks want them away until `wanted`.
    ///
    /// All hardcore blocks together keep them away for at most
    /// [`MAX_HARDCORE_SECONDS`] in one stretch; a gap shorter than
    /// [`HARDCORE_BREAK`] doesn't end a stretch, and after a full one the
    /// rights come back for that long, however the blocks were chained.
    pub(super) fn hardcore_cap(&mut self, now: f64, wanted: f64) -> f64 {
        let recent = self.hardcore_stretch(now).is_some();
        if wanted <= now {
            if self.p.hardcore_since != 0.0 && !recent {
                self.p.hardcore_since = 0.0;
                self.p.hardcore_last = 0.0;
                self.runtime_dirty = true;
            }
            self.was_hardcore = false;
            return 0.0;
        }
        if !recent {
            self.p.hardcore_since = now;
            self.runtime_dirty = true;
        }
        let end = self.p.hardcore_since + MAX_HARDCORE_SECONDS;
        if now >= end {
            // The rights came back at `end`, and stay back for a while.
            self.p.hardcore_last = self.p.hardcore_last.max(end);
            if self.was_hardcore {
                self.was_hardcore = false;
                self.push_event(
                    now,
                    "hardcore_break",
                    "Administrator rights are back for an hour",
                    format!(
                        "Hardcore blocks kept them away for 7 days in a row. Blocking goes on; \
                         hardcore mode resumes after {}.",
                        format_time(self.p.hardcore_last + HARDCORE_BREAK)
                    ),
                );
            }
            return 0.0;
        }
        self.was_hardcore = true;
        self.p.hardcore_last = now;
        wanted.min(end)
    }

    /// Start of the running stretch of hardcore mode, or of one that ended
    /// less than [`HARDCORE_BREAK`] ago (a new hardcore block continues it).
    fn hardcore_stretch(&self, now: f64) -> Option<f64> {
        (self.p.hardcore_since != 0.0 && now - self.p.hardcore_last < HARDCORE_BREAK)
            .then_some(self.p.hardcore_since)
    }

    /// Refuse to keep administrator rights away from `start` to `end` for
    /// longer than [`MAX_HARDCORE_SECONDS`] (`start`: the beginning of the
    /// block's window, or of the stretch of hardcore mode it continues).
    pub(super) fn check_hardcore_length(
        &self,
        name: &str,
        start: f64,
        end: f64,
        now: f64,
    ) -> R<()> {
        let start = start.min(self.hardcore_stretch(now).unwrap_or(start));
        let limit = start + MAX_HARDCORE_SECONDS;
        if end <= limit {
            return Ok(());
        }
        if limit <= now {
            return Err(format!(
                "Hardcore blocks have kept administrator rights away for 7 days in a row, so \
                 they are back for an hour. “{name}” can be hardcore again after {}.",
                format_time(self.p.hardcore_last.max(limit) + HARDCORE_BREAK)
            )
            .into());
        }
        Err(format!(
            "“{name}” is hardcore, so it can run for at most 7 days in one go (together with \
             hardcore blocks before it that ended less than an hour earlier), here until {}. \
             Administrator rights must come back now and then, e.g. for updates.",
            format_time(limit)
        )
        .into())
    }

    /// [`Self::check_hardcore_length`] for a block that is on with new settings,
    /// unless they don't make its window longer.
    pub(super) fn check_hardcore_end(&self, b: &Block, old: Option<&Block>, now: f64) -> R<()> {
        let before = old.and_then(|b| b.hardcore_until(now)).unwrap_or(0.0);
        match b.window(now) {
            Some((start, end)) if b.config.lock == LockKind::Hardcore && end > before => {
                self.check_hardcore_length(&b.config.name, start, end, now)
            }
            _ => Ok(()),
        }
    }
}

/// Hardcore blocks take administrator rights away while they run, so their
/// schedules (together) must leave time free every week.
pub(super) fn check_hardcore_schedules<'a>(
    configs: impl IntoIterator<Item = &'a BlockConfig>,
) -> R<()> {
    let hardcore = |c: &&BlockConfig| c.lock == LockKind::Hardcore && c.schedule_enabled;
    let hardcore = configs.into_iter().filter(hardcore);
    let minutes: BTreeSet<_> = hardcore
        .flat_map(|c| schedule_minutes(&c.schedule))
        .collect();
    if minutes.len() >= WEEK_MINUTES as usize {
        return Err(
            "Hardcore schedules must leave some time free every week, so \
                    administrator rights come back now and then (e.g. for updates)"
                .into(),
        );
    }
    Ok(())
}

use std::collections::BTreeMap;
use std::sync::Arc;

use deepwork_core::model::{
    Block, BlockConfig, BlockRuntime, COOLDOWN_CLAIM_WINDOW, EXIT_COOLDOWN_GRACE, TimeZone, Window,
    pin_zone, today_key, zones_differ,
};

use super::warnings::WarningKind;
use super::{Daemon, PersistedZone};

/// Cumulative or single-step wall-vs-monotonic skew (seconds) that triggers
/// timer compensation.
pub(super) const CLOCK_SKEW_THRESHOLD: f64 = 3.0;
/// Maximum normal NTP slew rate (500 ppm) tolerated without accumulating skew.
const NTP_SLEW_RATE: f64 = 0.0005;
/// Upper bound (seconds) on per-step drift tolerance so long sleeps cannot hide
/// a deliberate multi-second clock jump.
const MAX_STEP_DRIFT_TOLERANCE: f64 = 1.5;

fn accumulate_skew(skew_acc: f64, wall_dt: f64, mono_dt: f64) -> f64 {
    let mono_dt = mono_dt.max(0.0);
    let step_skew = wall_dt - mono_dt;
    let tolerance = (mono_dt * NTP_SLEW_RATE).min(MAX_STEP_DRIFT_TOLERANCE);
    if step_skew.abs() > tolerance {
        return skew_acc + step_skew;
    }
    let bleed = tolerance.max(0.001);
    skew_acc.signum() * (skew_acc.abs() - bleed).max(0.0)
}

impl Daemon {
    /// Whether [`Self::sync_clock_and_zone`] would need to mutate clock state
    /// (initialize baselines, handle a counter reset/backward jump, or apply
    /// cumulative skew compensation).
    pub fn needs_clock_sync(&self, wall: f64, mono: f64) -> bool {
        match (self.last_wall, self.last_mono) {
            (Some(prev_wall), Some(prev_mono)) if mono >= prev_mono => {
                let skew = accumulate_skew(self.skew_acc, wall - prev_wall, mono - prev_mono);
                skew.abs() >= CLOCK_SKEW_THRESHOLD
            }
            _ => true,
        }
    }

    /// Synchronize wall/monotonic clock baselines and system time zone.
    /// Shared by startup reconciliation, the tick loop, and IPC requests.
    pub fn sync_clock_and_zone(&mut self, wall: f64, mono: f64, zone: TimeZone) {
        pin_zone(self.zone.clone().unwrap_or_else(|| zone.clone()));
        let jumped = match (self.last_wall, self.last_mono) {
            (Some(prev_wall), Some(prev_mono)) if mono >= prev_mono => {
                self.adjust_for_clock_jump(wall, wall - prev_wall, mono - prev_mono)
            }
            // Cross-restart without a usable monotonic delta (different boot,
            // counter reset, or platform without a boot-time counter). A
            // backward wall-clock jump is still unambiguously clock tampering.
            (Some(prev_wall), _) if wall < prev_wall - CLOCK_SKEW_THRESHOLD => {
                self.skew_acc = 0.0;
                self.adjust_for_clock_jump(wall, wall - prev_wall, 0.0)
            }
            _ => false,
        };
        self.clock_jumped_since_tick |= jumped;
        let next_mono = crate::STEADY_IS_BOOT_TIME.then_some(mono);
        let next_boot_id = (!self.boot_id.is_empty()).then(|| self.boot_id.clone());
        let is_new = self.p.last_wall.is_none()
            || self.p.last_mono.is_some() != next_mono.is_some()
            || self.p.last_boot_id != next_boot_id;
        let interval = crate::persist::STATS_SAVE_INTERVAL.as_secs_f64();
        let marked = self.last_baseline_mark_mono;
        if jumped || is_new || marked.is_none_or(|at| mono < at || mono - at >= interval) {
            self.runtime_dirty = true;
            self.last_baseline_mark_mono = Some(mono);
        }
        (self.last_wall, self.last_mono) = (Some(wall), Some(mono));
        (self.p.last_wall, self.p.last_mono) = (Some(wall), next_mono);
        self.p.last_boot_id = next_boot_id;
        self.follow_zone(zone, wall);
    }

    /// Clock tamper protection: accumulates how far the clock and the time that
    /// really went by differ, and moves every active timer along once it's more
    /// than a little, so that what is left of them stays the same.
    pub(super) fn adjust_for_clock_jump(&mut self, now: f64, wall_dt: f64, mono_dt: f64) -> bool {
        self.skew_acc = accumulate_skew(self.skew_acc, wall_dt, mono_dt);
        if self.skew_acc.abs() < CLOCK_SKEW_THRESHOLD {
            return false;
        }
        let skew = std::mem::take(&mut self.skew_acc);
        let real_now = now - skew;
        // Timers up to here had ended and stay so: on the old clock and, if it
        // went back, on the new one as well.
        let ended = real_now.min(now);
        // Schedules follow the wall clock, so a jump in either direction could
        // move wall time out of an active scheduled window. Keep it running for
        // the time it had left by turning it into a session.
        let moved = |(start, end): Window| (start + skew, end + skew);
        let freeze = self.scheduled_freeze(real_now).map(moved);
        let old_day = today_key(real_now);
        let mut config_changed = false;
        for b in &mut self.p.blocks {
            let window = b.sched_window(real_now).map(moved);
            let period = b.usage_period_key(real_now);
            shift_block_runtime_timers(&mut b.rt, ended, skew);
            config_changed |= shift_block_config_timers(&mut b.config, ended, skew);
            preserve_scheduled_window(b, window, now, false);
            carry_over_usage(b, &old_day, &period, now);
        }
        self.shift_daemon_timers(ended, skew);
        self.p.frozen_until = self.p.frozen_until.max(freeze.map_or(0.0, |w| w.1));
        self.runtime_changed();
        if config_changed {
            self.config_changed();
        }
        let body = "Timers were adjusted so the clock change doesn't end any blocks early.";
        self.push_event(now, "clock", "Clock change detected", body);
        true
    }

    fn shift_daemon_timers(&mut self, ended: f64, skew: f64) {
        let guesses = self.p.guesses.values_mut();
        for (_, next) in guesses.chain(self.random_backoff.values_mut()) {
            shift_if_after(next, ended, skew);
        }
        for c in self.challenges.values_mut() {
            c.issued_at += skew;
            c.expires_at += skew;
        }
        self.challenge_requests
            .values_mut()
            .flatten()
            .for_each(|ts| *ts += skew);
        shift_if_after(&mut self.p.frozen_until, ended, skew);
        shift_if_after(&mut self.p.freeze_skip_until, ended, skew);
        if self.p.freeze_exit_cooldown_until > 0.0 {
            shift_if_after(
                &mut self.p.freeze_exit_cooldown_until,
                ended - EXIT_COOLDOWN_GRACE,
                skew,
            );
        }
        // Sessions in the history that are still running keep their length.
        for rec in self.sessions.iter_mut().filter(|s| s.end_ts.is_none()) {
            rec.start_ts += skew;
            self.sessions_dirty = true;
        }
        // How long hardcore mode has been on stays the same.
        for t in [&mut self.p.hardcore_since, &mut self.p.hardcore_last] {
            if *t != 0.0 {
                *t += skew;
            }
        }
        // Breaks end later or earlier, so what was already said about that is
        // remembered for the new time.
        let secs = skew.round() as i64;
        let warnings = std::mem::take(&mut self.sent_warnings);
        self.sent_warnings = warnings
            .into_iter()
            .map(|mut key| {
                if key.kind == WarningKind::BreakEnd {
                    key.target_sec = key.target_sec.saturating_add(secs);
                }
                key
            })
            .collect();
        for at in self.announced_cooldowns.values_mut() {
            *at = at.saturating_add(secs);
        }
    }

    /// Whether [`Self::follow_zone`] would mutate state for `zone` at `now`.
    pub fn needs_zone_update(&self, zone: &TimeZone, now: f64) -> bool {
        self.zone
            .as_ref()
            .is_none_or(|old| zones_differ(old, zone, now))
    }

    fn adopt_zone(&mut self, zone: TimeZone, now: f64) {
        let persisted = Some(PersistedZone::from_zone(&zone, now));
        if self.p.last_zone != persisted {
            self.p.last_zone = persisted;
            self.runtime_dirty = true;
        }
        self.zone = Some(zone);
        self.pin();
    }

    /// Goes by the time zone of the system. Requests do this too, before they
    /// look at any schedule: a lock check in the new zone must not come before
    /// the running windows of the old one are kept. Everything after it goes by
    /// the zone seen here, even if the system's changes in between.
    ///
    /// Windows lets every user change the zone, so a change can't end a block
    /// early: scheduled windows that were running in the old zone keep running,
    /// as sessions, for the time they had left, and break allowance already used
    /// today carries over if the local date changes. While a block is committed
    /// or a scheduled freeze starts soon, the old zone stays until they start or
    /// resolve. Later windows follow the new zone.
    pub fn follow_zone(&mut self, zone: TimeZone, now: f64) {
        let Some(old) = self
            .zone
            .clone()
            .filter(|old| zones_differ(old, &zone, now))
        else {
            return self.adopt_zone(zone, now);
        };
        pin_zone(old.clone());
        let committed = |b| self.commitment(b, now).is_some();
        if self.freeze_imminent(now) || self.p.blocks.iter().any(committed) {
            return self.adopt_zone(old, now);
        }
        let old_day = today_key(now);
        let freeze = self.scheduled_freeze(now);
        let blocks = self.p.blocks.iter();
        let before: Vec<_> = blocks
            .map(|b| (b.sched_window(now), b.usage_period_key(now)))
            .collect();
        self.adopt_zone(zone, now);
        let mut kept = freeze.is_some();
        for (b, (window, period)) in self.p.blocks.iter_mut().zip(before) {
            kept |= preserve_scheduled_window(b, window, now, true);
            self.runtime_dirty |= carry_over_usage(b, &old_day, &period, now);
        }
        self.sent_warnings
            .retain(|k| k.kind == WarningKind::BreakEnd);
        self.plan_dirty = true;
        if kept {
            self.p.frozen_until = self.p.frozen_until.max(freeze.map_or(0.0, |w| w.1));
            self.runtime_dirty = true;
            let body = "Scheduled blocks that were on keep running for the time they had left.";
            self.push_event(now, "clock", "Time zone change detected", body);
        }
    }

    /// [`Self::follow_zone`] with the zone that the system has now.
    #[cfg(test)]
    pub(super) fn follow_system_zone(&mut self, now: f64) {
        self.follow_zone(deepwork_core::model::system_zone(), now);
    }
}

/// Moves a timer along with the clock. After a jump back, timers that ended
/// lately have to move too: they'd lie in the future and start over.
fn shift_if_after(ts: &mut f64, cutoff: f64, skew: f64) {
    if *ts > cutoff {
        *ts += skew;
    }
}

/// Counts what was used on one day or in one period for the next one, unless
/// that has more already. Tells whether that changed anything.
pub(super) fn carry_over(used: &mut BTreeMap<String, f64>, from: &str, to: &str) -> bool {
    let get = |key| used.get(key).copied().unwrap_or(0.0);
    let old = get(from);
    let is_more = old > get(to);
    if is_more {
        used.insert(to.into(), old);
    }
    is_more
}

fn carry_over_usage(b: &mut Block, old_day: &str, old_period: &str, now: f64) -> bool {
    let period = b.usage_period_key(now);
    let allowance = carry_over(&mut b.rt.allowance_used, old_day, &today_key(now));
    carry_over(&mut b.rt.usage_used, old_period, &period) || allowance
}

/// Turns a scheduled window that was on into a session.
pub(super) fn preserve_scheduled_window(
    b: &mut Block,
    window: Option<Window>,
    now: f64,
    pull_start_earlier: bool,
) -> bool {
    let Some((start, end)) = window.filter(|w| w.1 > now) else {
        return false;
    };
    if !b.session_active(now) || (pull_start_earlier && start < b.rt.session_start) {
        b.rt.session_start = start;
    }
    b.rt.session_until = b.rt.session_until.max(end);
    true
}

fn shift_block_runtime_timers(rt: &mut BlockRuntime, ended: f64, skew: f64) {
    // A running block keeps the time it has been on, and with it the rhythm of
    // focus and breaks.
    for ts in [&mut rt.session_start, &mut rt.cycle_start] {
        if *ts > 0.0 {
            *ts += skew;
        }
    }
    for ts in [
        &mut rt.session_until,
        &mut rt.skip_until,
        &mut rt.schedule_paused_until,
        &mut rt.pause_until,
        &mut rt.break_cooldown_until,
        &mut rt.session_unlocked_until,
        &mut rt.settings_unlocked_until,
        &mut rt.undo_grace_until,
    ] {
        shift_if_after(ts, ended, skew);
    }
    if rt.cooldown_unlock_at > 0.0 && rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW > ended {
        rt.cooldown_unlock_first_ready_at = rt.cooldown_effective_first_ready_at() + skew;
        rt.cooldown_unlock_at += skew;
    }
    for cd in rt.exit_cooldowns.values_mut() {
        if cd.until > 0.0 && cd.until + EXIT_COOLDOWN_GRACE > ended {
            cd.until += skew;
            cd.first_ready_at += skew;
        }
    }
}

pub(super) fn shift_block_config_timers(
    config: &mut Arc<BlockConfig>,
    ended: f64,
    skew: f64,
) -> bool {
    let is_after = |s: &[f64; 2]| s[1] > ended;
    if config.protect_until <= ended && !config.one_off_sessions.iter().any(is_after) {
        return false;
    }
    let config = Arc::make_mut(config);
    shift_if_after(&mut config.protect_until, ended, skew);
    for session in config.one_off_sessions.iter_mut().filter(|s| is_after(s)) {
        *session = session.map(|ts| ts + skew);
    }
    true
}

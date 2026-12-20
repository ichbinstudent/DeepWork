use std::sync::Arc;

use deepwork_core::model::{
    COOLDOWN_CLAIM_WINDOW, EXIT_COOLDOWN_GRACE, TimeZone, minute_of_week, minute_of_week_in,
    pin_zone, system_zone, today_key, today_key_in, zones_differ,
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
    let tol = (mono_dt * NTP_SLEW_RATE).min(MAX_STEP_DRIFT_TOLERANCE);
    if step_skew.abs() <= tol {
        let bleed = tol.max(0.001);
        if skew_acc.abs() <= bleed {
            0.0
        } else {
            skew_acc - skew_acc.signum() * bleed
        }
    } else {
        skew_acc + step_skew
    }
}

impl Daemon {
    /// Whether [`Self::sync_clock_and_zone`] would need to mutate clock state
    /// (initialize baselines, handle a counter reset/backward jump, or apply
    /// cumulative skew compensation).
    pub fn needs_clock_sync(&self, wall: f64, mono: f64) -> bool {
        match (self.last_wall, self.last_mono) {
            (Some(prev_wall), Some(prev_mono)) if mono >= prev_mono => {
                let next_skew = accumulate_skew(self.skew_acc, wall - prev_wall, mono - prev_mono);
                next_skew.abs() >= CLOCK_SKEW_THRESHOLD
            }
            _ => true,
        }
    }

    /// Synchronize wall/monotonic clock baselines and system time zone.
    /// Shared by startup reconciliation, the tick loop, and IPC requests.
    pub fn sync_clock_and_zone(&mut self, wall: f64, mono: f64, zone: TimeZone) {
        let prev_zone = self.zone.clone().unwrap_or_else(|| zone.clone());
        let jumped = match (self.last_wall, self.last_mono) {
            (Some(prev_wall), Some(prev_mono)) if mono >= prev_mono => {
                pin_zone(prev_zone);
                self.adjust_for_clock_jump(wall, wall - prev_wall, mono - prev_mono)
            }
            (Some(prev_wall), _) => {
                // Cross-restart without a usable monotonic delta (different boot,
                // counter reset, or platform without a boot-time counter). A
                // backward wall-clock jump is still unambiguously clock tampering.
                if wall < prev_wall - CLOCK_SKEW_THRESHOLD {
                    pin_zone(prev_zone);
                    self.skew_acc = 0.0;
                    self.adjust_for_clock_jump(wall, wall - prev_wall, 0.0)
                } else {
                    false
                }
            }
            (None, _) => false,
        };
        if jumped {
            self.clock_jumped_since_tick = true;
        }
        self.last_wall = Some(wall);
        self.last_mono = Some(mono);
        self.p.last_wall = Some(wall);
        self.p.last_mono = crate::STEADY_IS_BOOT_TIME.then_some(mono);
        self.p.last_boot_id = (!self.boot_id.is_empty()).then(|| self.boot_id.clone());
        self.follow_zone_with(zone, wall);
    }

    pub(super) fn adjust_for_clock_jump(&mut self, now: f64, wall_dt: f64, mono_dt: f64) -> bool {
        // Clock tamper protection: accumulate wall-vs-monotonic skew across
        // ticks and shift every active timer once cumulative skew crosses the
        // threshold so remaining durations stay intact.
        self.skew_acc = accumulate_skew(self.skew_acc, wall_dt, mono_dt);
        if self.skew_acc.abs() >= CLOCK_SKEW_THRESHOLD {
            let skew = self.skew_acc;
            self.skew_acc = 0.0;
            let real_now = now - skew;
            let shift = |t: &mut f64| {
                if *t > real_now {
                    *t += skew;
                }
            };
            let mut config_changed = false;
            let real_now_mow = (skew > 0.0).then(|| minute_of_week(real_now));
            let compiled_schedules = &self.compiled_schedules;
            let old_key = today_key(real_now);
            let new_key = today_key(now);
            for b in &mut self.p.blocks {
                // Schedules follow the wall clock, so a jump forward could
                // skip the rest of a scheduled window. Keep it running for
                // the time it had left by turning it into a session.
                let window = if let Some(mow) = real_now_mow {
                    if let Some(compiled) = compiled_schedules.get(&b.id) {
                        b.sched_window_at(real_now, compiled, mow)
                    } else {
                        b.sched_window(real_now)
                    }
                } else {
                    None
                };
                shift(&mut b.rt.session_until);
                shift(&mut b.rt.session_start);
                shift(&mut b.rt.cycle_start);
                shift(&mut b.rt.pause_until);
                shift(&mut b.rt.break_cooldown_until);
                shift(&mut b.rt.session_unlocked_until);
                shift(&mut b.rt.settings_unlocked_until);
                shift(&mut b.rt.undo_grace_until);
                if b.rt.cooldown_unlock_at > 0.0
                    && b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW > now - skew
                {
                    b.rt.cooldown_unlock_at += skew;
                }
                for until in b.rt.exit_cooldowns.values_mut() {
                    if *until > 0.0 && *until + EXIT_COOLDOWN_GRACE > now - skew {
                        *until += skew;
                    }
                }
                if b.config.protect_until > now - skew {
                    Arc::make_mut(&mut b.config).protect_until += skew;
                    config_changed = true;
                }
                if let Some((start, end)) = window {
                    let remaining = end - real_now;
                    if remaining > 0.0 {
                        if !b.session_active(now) {
                            b.rt.session_start = now - (real_now - start);
                        }
                        b.rt.session_until = b.rt.session_until.max(now + remaining);
                    }
                }
                if old_key != new_key
                    && let Some(&old_used) = b.rt.allowance_used.get(&old_key)
                    && old_used > 0.0
                {
                    let entry = b.rt.allowance_used.entry(new_key.clone()).or_default();
                    if old_used > *entry {
                        *entry = old_used;
                    }
                }
            }
            for (_, next) in self.p.guesses.values_mut() {
                shift(next);
            }
            for (_, next) in self.random_backoff.values_mut() {
                shift(next);
            }
            for c in self.challenges.values_mut() {
                c.issued_at += skew;
                c.expires_at += skew;
            }
            for recent in self.challenge_requests.values_mut() {
                for ts in recent.iter_mut() {
                    *ts += skew;
                }
            }
            shift(&mut self.p.frozen_until);
            // How long hardcore mode has been on stays the same.
            for t in [&mut self.p.hardcore_since, &mut self.p.hardcore_last] {
                if *t != 0.0 {
                    *t += skew;
                }
            }
            // Break timers shifted by `skew`, so shift deduplication keys for
            // break-end warnings by the same amount to avoid duplicate alerts.
            let skew_sec = skew.round() as i64;
            let shifted = self
                .sent_warnings
                .drain()
                .map(|mut k| {
                    if k.kind == WarningKind::BreakEnd {
                        k.target_sec = k.target_sec.saturating_add(skew_sec);
                    }
                    k
                })
                .collect();
            self.sent_warnings = shifted;
            self.runtime_dirty = true;
            if config_changed {
                self.config_dirty = true;
                self.bump_config_version();
            }
            self.plan_dirty = true;
            self.push_event(
                now,
                "clock",
                "Clock change detected".into(),
                "Timers were adjusted so the clock change doesn't end any blocks early.".into(),
            );
            return true;
        }
        false
    }

    /// Whether `follow_zone_with` would mutate state for `zone` at `now`.
    pub fn needs_zone_update(&self, zone: &TimeZone, now: f64) -> bool {
        match &self.zone {
            None => true,
            Some(old) => zones_differ(old, zone, now),
        }
    }

    /// Notice a change of the system's time zone. Requests do this too, before
    /// they look at any schedule: a lock check in the new zone must not come
    /// before the running windows of the old one are kept.
    /// Everything after it goes by the zone seen here, even if the system's
    /// changes in between.
    pub(super) fn follow_zone(&mut self, now: f64) {
        self.follow_zone_with(system_zone(), now);
    }

    pub fn follow_zone_with(&mut self, zone: TimeZone, now: f64) {
        pin_zone(zone.clone());
        let persisted = PersistedZone::from_zone(&zone, now);
        if self.p.last_zone.as_ref() != Some(&persisted) {
            self.p.last_zone = Some(persisted);
        }
        if let Some(old) = self.zone.replace(zone.clone())
            && zones_differ(&old, &zone, now)
        {
            self.zone_changed(&old, now);
        }
    }

    /// The system's time zone changed, which Windows lets every user do.
    /// Scheduled windows that were running in the old zone keep running, as
    /// sessions, for the time they had left, so the change can't end a block
    /// early. Break allowance already used today carries over if the local
    /// date changes. Later windows follow the new zone.
    pub(super) fn zone_changed(&mut self, old: &TimeZone, now: f64) {
        let mut kept = false;
        let mut carried = false;
        let old_key = today_key_in(now, old);
        let new_key = today_key(now);
        let old_mow = minute_of_week_in(now, old);
        let compiled_schedules = &self.compiled_schedules;
        for b in &mut self.p.blocks {
            let old_window = if let Some(compiled) = compiled_schedules.get(&b.id) {
                b.sched_window_at(now, compiled, old_mow)
            } else {
                b.sched_window_in(now, old)
            };
            if let Some((start, end)) = old_window
                && end > now
            {
                if !b.session_active(now) || start < b.rt.session_start {
                    b.rt.session_start = start;
                }
                b.rt.session_until = b.rt.session_until.max(end);
                kept = true;
            }
            if old_key != new_key
                && let Some(&old_used) = b.rt.allowance_used.get(&old_key)
                && old_used > 0.0
            {
                let entry = b.rt.allowance_used.entry(new_key.clone()).or_default();
                if old_used > *entry {
                    *entry = old_used;
                    carried = true;
                }
            }
        }
        if kept || carried {
            self.runtime_dirty = true;
        }
        self.sent_warnings
            .retain(|k| k.kind != WarningKind::Schedule);
        self.plan_dirty = true;
        if kept {
            self.push_event(
                now,
                "clock",
                "Time zone change detected".into(),
                "Scheduled blocks that were on keep running for the time they had left.".into(),
            );
        }
    }
}

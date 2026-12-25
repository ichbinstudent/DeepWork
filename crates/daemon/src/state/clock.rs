use std::collections::BTreeMap;
use std::sync::Arc;

use deepwork_core::model::{
    Block, BlockConfig, BlockRuntime, COOLDOWN_CLAIM_WINDOW, CompiledSchedule, EXIT_COOLDOWN_GRACE,
    TimeZone, current_zone, minute_of_week, minute_of_week_in, pin_zone, system_zone, today_key,
    today_key_in, zones_differ,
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
        let next_mono = crate::STEADY_IS_BOOT_TIME.then_some(mono);
        let next_boot_id = (!self.boot_id.is_empty()).then(|| self.boot_id.clone());
        let baseline_init =
            self.p.last_wall.is_none() || self.p.last_mono.is_some() != next_mono.is_some();
        let boot_changed = self.p.last_boot_id != next_boot_id;
        let periodic_drift = self.last_baseline_mark_mono.is_none_or(|prev| {
            mono < prev || (mono - prev) >= crate::persist::STATS_SAVE_INTERVAL.as_secs_f64()
        });
        if jumped || baseline_init || boot_changed || periodic_drift {
            self.runtime_dirty = true;
            self.last_baseline_mark_mono = Some(mono);
        }
        self.last_wall = Some(wall);
        self.last_mono = Some(mono);
        self.p.last_wall = Some(wall);
        self.p.last_mono = next_mono;
        self.p.last_boot_id = next_boot_id;
        self.follow_zone_with(zone, wall);
    }

    pub(super) fn adjust_for_clock_jump(&mut self, now: f64, wall_dt: f64, mono_dt: f64) -> bool {
        // Clock tamper protection: accumulate wall-vs-monotonic skew across
        // ticks and shift every active timer once cumulative skew crosses the
        // threshold so remaining durations stay intact.
        self.skew_acc = accumulate_skew(self.skew_acc, wall_dt, mono_dt);
        if self.skew_acc.abs() < CLOCK_SKEW_THRESHOLD {
            return false;
        }
        let skew = self.skew_acc;
        self.skew_acc = 0.0;
        let real_now = now - skew;
        let jump = ClockJump {
            now,
            real_now,
            ended: real_now.min(now),
            skew,
            real_now_mow: minute_of_week(real_now),
            old_key: today_key(real_now),
            new_key: today_key(now),
        };
        let compiled_schedules = &self.compiled_schedules;
        let mut config_changed = false;
        for b in &mut self.p.blocks {
            if shift_block_for_clock_jump(b, compiled_schedules.get(&b.id), &jump) {
                config_changed = true;
            }
        }
        let active_scheduled_freeze_rem =
            self.scheduled_freeze_remaining(real_now, jump.real_now_mow);
        self.shift_daemon_timers_for_clock_jump(jump.ended, skew);
        self.preserve_scheduled_freeze(now, active_scheduled_freeze_rem);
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
        true
    }

    fn scheduled_freeze_remaining(&self, now: f64, mow: f64) -> Option<f64> {
        self.scheduled_freeze_window_at(now, mow)
            .map(|(_, end)| end - now)
            .filter(|&rem| rem > 0.0)
    }

    fn preserve_scheduled_freeze(&mut self, target_now: f64, remaining: Option<f64>) -> bool {
        let Some(remaining) = remaining.filter(|&rem| rem > 0.0) else {
            return false;
        };
        self.p.frozen_until = self.p.frozen_until.max(target_now + remaining);
        true
    }

    fn shift_daemon_timers_for_clock_jump(&mut self, ended: f64, skew: f64) {
        for (_, next) in self.p.guesses.values_mut() {
            shift_if_after(next, ended, skew);
        }
        for (_, next) in self.random_backoff.values_mut() {
            shift_if_after(next, ended, skew);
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
        shift_if_after(&mut self.p.frozen_until, ended, skew);
        shift_if_after(&mut self.p.freeze_skip_until, ended, skew);
        if self.p.freeze_exit_cooldown_until > 0.0
            && self.p.freeze_exit_cooldown_until + EXIT_COOLDOWN_GRACE > ended
        {
            self.p.freeze_exit_cooldown_until += skew;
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
        self.shift_warning_keys(skew);
    }

    fn shift_warning_keys(&mut self, skew: f64) {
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
        for unlock_sec in self.announced_cooldowns.values_mut() {
            *unlock_sec = unlock_sec.saturating_add(skew_sec);
        }
    }

    /// Whether `follow_zone_with` would mutate state for `zone` at `now`.
    pub fn needs_zone_update(&self, zone: &TimeZone, now: f64) -> bool {
        match &self.zone {
            None => true,
            Some(old) => zones_differ(old, zone, now),
        }
    }

    fn pin_and_persist_zone(&mut self, zone: &TimeZone, now: f64) {
        pin_zone(zone.clone());
        let persisted = PersistedZone::from_zone(zone, now);
        if self.p.last_zone.as_ref() != Some(&persisted) {
            self.p.last_zone = Some(persisted);
            self.runtime_dirty = true;
        }
    }

    fn has_imminent_guard_in(&self, zone: &TimeZone, now: f64) -> bool {
        let mow = minute_of_week_in(now, zone);
        if self.freeze_imminent_in(now, zone, mow) {
            return true;
        }
        self.p.blocks.iter().any(|b| {
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, zone);
            self.commitment_locked_at(b, now, mow, zone, in_window, in_undo_grace)
                .is_some()
        })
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
        if let Some(old) = self.zone.clone()
            && zones_differ(&old, &zone, now)
        {
            pin_zone(zone.clone());
            self.zone = Some(zone.clone());
            if self.zone_changed(&old, now) {
                self.pin_and_persist_zone(&zone, now);
            }
            return;
        }
        self.pin_and_persist_zone(&zone, now);
        self.zone = Some(zone);
    }

    /// The system's time zone changed, which Windows lets every user do.
    /// Scheduled windows that were running in the old zone keep running, as
    /// sessions, for the time they had left, so the change can't end a block
    /// early. Break allowance already used today carries over if the local
    /// date changes. Imminent commitment locks and scheduled freeze guards
    /// keep the old zone pinned until they start or resolve. Later windows
    /// follow the new zone.
    ///
    /// Returns `true` if the timezone change was adopted, or `false` if it was
    /// deferred because an imminent guard is active in `old`.
    pub(super) fn zone_changed(&mut self, old: &TimeZone, now: f64) -> bool {
        let new_zone = current_zone();
        pin_zone(old.clone());
        if self.has_imminent_guard_in(old, now) {
            self.pin_and_persist_zone(old, now);
            self.zone = Some(old.clone());
            return false;
        }
        pin_zone(new_zone.clone());
        let mut kept = false;
        let mut carried = false;
        let old_key = today_key_in(now, old);
        let new_key = today_key(now);
        let old_mow = minute_of_week_in(now, old);
        let compiled_schedules = &self.compiled_schedules;
        for b in &mut self.p.blocks {
            let old_window = match compiled_schedules.get(&b.id) {
                Some(compiled) => b.sched_window_at(now, compiled, old_mow),
                None => b.sched_window_in(now, old),
            };
            if preserve_scheduled_window(b, old_window, now, true) {
                kept = true;
            }
            let old_usage_key = b.usage_period_key_in(now, old);
            let new_usage_key = b.usage_period_key_in(now, &new_zone);
            if carry_over_block_usage(
                &mut b.rt,
                &old_key,
                &new_key,
                &old_usage_key,
                &new_usage_key,
            ) {
                carried = true;
            }
        }
        let active_scheduled_freeze_rem = self.scheduled_freeze_remaining(now, old_mow);
        if self.preserve_scheduled_freeze(now, active_scheduled_freeze_rem) {
            kept = true;
        }
        if kept || carried {
            self.runtime_dirty = true;
        }
        self.sent_warnings
            .retain(|k| !matches!(k.kind, WarningKind::Schedule | WarningKind::FreezeStarting));
        self.plan_dirty = true;
        if kept {
            self.push_event(
                now,
                "clock",
                "Time zone change detected".into(),
                "Scheduled blocks that were on keep running for the time they had left.".into(),
            );
        }
        true
    }
}

struct ClockJump {
    now: f64,
    real_now: f64,
    /// Timers up to here had ended and stay so: on the old clock and, if it
    /// went back, on the new one as well.
    ended: f64,
    skew: f64,
    real_now_mow: f64,
    old_key: String,
    new_key: String,
}

/// Moves a timer along with the clock. After a jump back, timers that ended
/// lately have to move too: they'd lie in the future and start over.
fn shift_if_after(ts: &mut f64, cutoff: f64, skew: f64) {
    if *ts > cutoff {
        *ts += skew;
    }
}

pub(super) fn carry_over_daily_counter(
    map: &mut BTreeMap<String, f64>,
    old_key: &str,
    new_key: &str,
) -> bool {
    if old_key == new_key {
        return false;
    }
    let Some(&old_used) = map.get(old_key) else {
        return false;
    };
    if old_used <= 0.0 {
        return false;
    }
    let entry = map.entry(new_key.to_owned()).or_default();
    if old_used > *entry {
        *entry = old_used;
        true
    } else {
        false
    }
}

fn carry_over_block_usage(
    rt: &mut BlockRuntime,
    old_day_key: &str,
    new_day_key: &str,
    old_usage_key: &str,
    new_usage_key: &str,
) -> bool {
    let allowance = carry_over_daily_counter(&mut rt.allowance_used, old_day_key, new_day_key);
    let usage = carry_over_daily_counter(&mut rt.usage_used, old_usage_key, new_usage_key);
    allowance || usage
}

pub(super) fn preserve_scheduled_window(
    b: &mut Block,
    window: Option<(f64, f64)>,
    now: f64,
    pull_start_earlier: bool,
) -> bool {
    let Some((start, end)) = window else {
        return false;
    };
    if end <= now {
        return false;
    }
    if !b.session_active(now) || (pull_start_earlier && start < b.rt.session_start) {
        b.rt.session_start = start;
    }
    b.rt.session_until = b.rt.session_until.max(end);
    true
}

fn shift_block_runtime_timers(rt: &mut BlockRuntime, ended: f64, skew: f64) {
    let BlockRuntime {
        session_start,
        session_until,
        skip_until,
        schedule_paused_until,
        session_unlocked_until,
        settings_unlocked_until,
        pause_until,
        break_cooldown_until,
        cycle_start,
        undo_grace_until,
        cooldown_unlock_at,
        cooldown_unlock_first_ready_at,
        exit_cooldowns,
        // Non-timestamp fields or date-keyed maps handled separately:
        pause_grant: _,
        pause_key: _,
        pomodoro_override: _,
        lock_boot_id: _,
        protect_boot_id: _,
        cooldown_unlock_extensions: _,
        allowance_used: _,
        usage_used: _,
    } = rt;

    // A running block keeps the time it has been on, and with it the rhythm of
    // focus and breaks.
    for ts in [session_start, cycle_start] {
        if *ts > 0.0 {
            *ts += skew;
        }
    }

    for ts in [
        session_until,
        skip_until,
        schedule_paused_until,
        pause_until,
        break_cooldown_until,
        session_unlocked_until,
        settings_unlocked_until,
        undo_grace_until,
    ] {
        shift_if_after(ts, ended, skew);
    }

    if *cooldown_unlock_at > 0.0 && *cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW > ended {
        if *cooldown_unlock_first_ready_at <= 0.0 {
            *cooldown_unlock_first_ready_at = *cooldown_unlock_at;
        }
        *cooldown_unlock_at += skew;
        *cooldown_unlock_first_ready_at += skew;
    }

    for cd in exit_cooldowns.values_mut() {
        if cd.until > 0.0 && cd.until + EXIT_COOLDOWN_GRACE > ended {
            cd.until += skew;
            if cd.first_ready_at > 0.0 {
                cd.first_ready_at += skew;
            }
        }
    }
}

pub(super) fn shift_block_config_timers(
    config: &mut Arc<BlockConfig>,
    ended: f64,
    skew: f64,
) -> bool {
    let mut config_changed = false;
    if config.protect_until > ended {
        Arc::make_mut(config).protect_until += skew;
        config_changed = true;
    }
    if config.one_off_sessions.iter().any(|s| s[1] > ended) {
        for s in &mut Arc::make_mut(config).one_off_sessions {
            if s[1] > ended {
                s[0] += skew;
                s[1] += skew;
            }
        }
        config_changed = true;
    }
    config_changed
}

fn shift_block_for_clock_jump(
    b: &mut Block,
    compiled: Option<&CompiledSchedule>,
    jump: &ClockJump,
) -> bool {
    // Schedules follow the wall clock, so a jump in either direction could
    // move wall time out of an active scheduled window. Keep it running for
    // the time it had left by turning it into a session.
    let window = match compiled {
        Some(compiled) => b.sched_window_at(jump.real_now, compiled, jump.real_now_mow),
        None => b.sched_window(jump.real_now),
    };
    shift_block_runtime_timers(&mut b.rt, jump.ended, jump.skew);
    let config_changed = shift_block_config_timers(&mut b.config, jump.ended, jump.skew);
    let preserved = window.and_then(|(start, end)| {
        let remaining = end - jump.real_now;
        (remaining > 0.0).then_some((jump.now - (jump.real_now - start), jump.now + remaining))
    });
    preserve_scheduled_window(b, preserved, jump.now, false);
    let zone = current_zone();
    let old_usage_key = b.usage_period_key_in(jump.real_now, &zone);
    let new_usage_key = b.usage_period_key_in(jump.now, &zone);
    carry_over_block_usage(
        &mut b.rt,
        &jump.old_key,
        &jump.new_key,
        &old_usage_key,
        &new_usage_key,
    );
    config_changed
}

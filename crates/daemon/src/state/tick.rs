use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use deepwork_core::model::{
    Block, COOLDOWN_CLAIM_WINDOW, DAY, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, EXIT_COOLDOWN_GRACE,
    LockKind, add_minute, minute_of_week, system_zone, today_key,
};
use deepwork_core::protocol::FREEZE_SESSION_BLOCK_ID;
use deepwork_core::{format_duration, format_time};

use crate::platform::{BlockedWebsiteCounts, UserActivity, WindowClose};
use crate::webfilter::{BlockMeta, SiteBlockEvent};

use super::breaks::{LOCKED_BREAK_COOLDOWN, has_break_cooldown};
use super::{Daemon, MAX_STATS_WEBSITES_PER_DAY, Plan, commitment, minutes_text, seconds_text};

/// The most time that counts for one tick, so that sleep or a clock jump can't
/// use up a limit at once.
const MAX_TICK: f64 = 5.0;

impl Daemon {
    /// Whether OS user activity (idle/screen-lock state) is needed on this tick:
    /// true when any block is enforcing, a freeze is active, or any usage-limited
    /// block is active.
    pub fn needs_user_activity(&self, now: f64) -> bool {
        self.pin();
        let needs = |b: &Block| b.usage_limit_active() || b.enforcing(now);
        self.p.blocks.iter().any(needs) || self.is_frozen(now) || self.is_coach_active()
    }

    /// Whether the user counts as active under the configured idle timeout.
    /// When the platform cannot report activity (`None`), defaults to active.
    pub fn is_user_active(&self, activity: Option<UserActivity>) -> bool {
        activity.is_none_or(|a| a.is_active(self.p.settings.idle_timeout_minutes))
    }

    /// Advance bookkeeping using the daemon's shared wall/monotonic clock baselines
    /// and the latest OS user-activity state.
    pub fn tick_clock(&mut self, wall: f64, mono: f64, user_active: bool) -> Arc<Plan> {
        let mono_dt = self
            .last_tick_mono
            .replace(mono)
            .map_or(0.0, |prev| mono - prev);
        self.sync_clock_and_zone(wall, mono, system_zone());
        let clock_jumped = std::mem::take(&mut self.clock_jumped_since_tick);
        self.finish_tick(wall, mono_dt, clock_jumped, user_active)
    }

    /// Advance bookkeeping. `wall_dt`/`mono_dt` are the seconds elapsed since
    /// the last tick according to the wall clock and the monotonic clock.
    #[cfg(test)]
    pub fn tick(&mut self, now: f64, wall_dt: f64, mono_dt: f64) -> Arc<Plan> {
        self.tick_with_activity(now, wall_dt, mono_dt, true)
    }

    /// Advance bookkeeping with explicit OS user-activity state (`false` when
    /// idle past the configured timeout or screen-locked).
    #[cfg(test)]
    pub fn tick_with_activity(
        &mut self,
        now: f64,
        wall_dt: f64,
        mono_dt: f64,
        user_active: bool,
    ) -> Arc<Plan> {
        let clock_jumped = self.adjust_for_clock_jump(now, wall_dt, mono_dt);
        self.follow_system_zone(now);
        self.finish_tick(now, mono_dt, clock_jumped, user_active)
    }

    fn finish_tick(
        &mut self,
        now: f64,
        mono_dt: f64,
        clock_jumped: bool,
        user_active: bool,
    ) -> Arc<Plan> {
        self.runtime_dirty |= expire(&mut self.p.freeze_skip_until, now);
        if self.p.freeze_exit_cooldown_until < now - EXIT_COOLDOWN_GRACE {
            self.runtime_dirty |= expire(&mut self.p.freeze_exit_cooldown_until, now);
        }
        self.advance_blocks(now);
        let plan = self.build_plan(now);
        self.emit_warnings(now, clock_jumped);
        self.update_stats(now, mono_dt, plan.frozen, user_active);
        plan
    }

    fn advance_blocks(&mut self, now: f64) {
        let frozen = self.is_frozen(now);
        let horizon = self.p.settings.commitment_horizon_seconds();
        let cutoff = today_key(now - 8.0 * DAY);
        let mut events = Vec::new();
        let mut config_changed = false;
        for b in &mut self.p.blocks {
            if b.config.one_off_sessions.iter().any(|s| s[1] <= now) {
                Arc::make_mut(&mut b.config)
                    .one_off_sessions
                    .retain(|s| s[1] > now);
                config_changed = true;
            }
            let before = b.rt.clone();
            sync_window_state(b, now, &self.boot_id);
            if frozen {
                b.rt.exit_cooldowns.clear();
                b.rt.clear_cooldown_unlock();
            }
            let locked = b.locked(now, &self.boot_id) || commitment(b, horizon, now).is_some();
            events.extend(advance_cooldown(
                b,
                locked,
                now,
                &mut self.announced_cooldowns,
            ));
            self.plan_dirty |= expire_timers(b, &cutoff, now);
            self.runtime_dirty |= b.rt != before;
        }
        if config_changed {
            self.config_changed();
        }
        for (kind, title, body) in events {
            self.push_event(now, kind, title, body);
        }
    }

    fn update_stats(&mut self, now: f64, mono_dt: f64, frozen: bool, user_active: bool) {
        let dt = mono_dt.clamp(0.0, MAX_TICK);
        let mut on: Vec<String> = self.was_enforcing.iter().cloned().collect();
        on.extend(frozen.then(|| FREEZE_SESSION_BLOCK_ID.into()));
        if user_active && dt > 0.0 && !on.is_empty() {
            let minute = minute_of_week(now) as u32 % 1440;
            let day = self.day(now);
            day.focus_seconds += dt;
            add_minute(&mut day.times, minute);
            for id in on {
                let block = self.block_day(&id, now);
                block.focus_seconds += dt;
                add_minute(&mut block.times, minute);
                if let Some(session) = self.running_session(&id) {
                    session.focus_seconds += dt;
                }
            }
            self.stats_dirty = true;
        }
        if self.p.stats.len() > 400 {
            let cutoff = today_key(now - 400.0 * DAY);
            let before = self.p.stats.len();
            self.p.stats.retain(|k, _| *k > cutoff);
            self.stats_dirty |= self.p.stats.len() != before;
        }
    }

    fn resolve_block_id_for_kill(&self, block_name: &str) -> Option<String> {
        let blocks = || self.p.blocks.iter();
        let named = |b: &&Block| b.config.name == block_name;
        blocks()
            .find(|b| named(b) && self.was_enforcing.contains(&b.id))
            .or_else(|| blocks().find(named))
            .or_else(|| blocks().find(|b| b.id == block_name))
            .map(|b| b.id.clone())
    }

    pub fn record_kills(&mut self, now: f64, kills: Vec<(String, String)>) {
        for (app, block) in kills {
            let day = self.day(now);
            day.blocked_apps += 1;
            *day.apps.entry(app.clone()).or_default() += 1;
            if let Some(id) = self.resolve_block_id_for_kill(&block) {
                let day = self.block_day(&id, now);
                day.blocked_apps += 1;
                *day.apps.entry(app.clone()).or_default() += 1;
                self.add_session_blocked(&id, 1);
            }
            let title = format!("{app} is blocked");
            self.push_event(now, "app_blocked", title, format!("Blocked by “{block}”"));
            self.runtime_dirty = true;
        }
    }

    pub fn record_site_blocks(&mut self, now: f64, blocks: Vec<SiteBlockEvent>) {
        for ev in blocks {
            if !self.extension().was_rendered(&ev.host, now) {
                let body = format_site_block_body(ev.meta.as_ref(), now);
                self.push_event(now, "site_blocked", format!("{} is blocked", ev.host), body);
            }
        }
    }

    pub fn record_window_closes(&mut self, now: f64, closes: Vec<WindowClose>) {
        for ev in closes {
            let title = format!("Closed “{}”", ev.title);
            let body = format!("Matched “{}” in “{}”", ev.rule, ev.block);
            self.push_event(now, "window_blocked", title, body);
        }
    }

    pub fn record_website_blocks(&mut self, now: f64, blocks: BlockedWebsiteCounts) {
        let mut by_block: BTreeMap<String, u32> = BTreeMap::new();
        let mut add = |id: &str, count: u32| {
            let sum = by_block.entry(id.into()).or_default();
            *sum = sum.saturating_add(count);
        };
        for ((domain, id), count) in blocks.domains {
            if count == 0 {
                continue;
            }
            self.stats_dirty = true;
            let day = self.day(now);
            day.blocked_websites = day.blocked_websites.saturating_add(count);
            count_website(&mut day.websites, &domain, count);
            if let Some(id) = id.filter(|id| !id.is_empty()) {
                count_website(&mut self.block_day(&id, now).websites, &domain, count);
                add(&id, count);
            }
        }
        for (id, count) in blocks.overflow_by_block {
            if count > 0 && !id.is_empty() {
                add(&id, count);
            }
        }
        if blocks.overflow > 0 {
            self.stats_dirty = true;
            let day = self.day(now);
            day.blocked_websites = day.blocked_websites.saturating_add(blocks.overflow);
        }
        for (id, count) in by_block {
            self.stats_dirty = true;
            let day = self.block_day(&id, now);
            day.blocked_websites = day.blocked_websites.saturating_add(count);
            self.add_session_blocked(&id, count);
        }
    }

    /// Record metered active app/website usage observed during the latest tick,
    /// pausing accounting while the user is idle or the session is locked.
    pub fn record_metered_usage(
        &mut self,
        now: f64,
        mono_dt: f64,
        active_blocks: &HashSet<String>,
        user_active: bool,
    ) {
        let blocks = self.p.blocks.iter();
        let periods: HashSet<_> = blocks
            .map(|b| (b.id.clone(), b.usage_period_key(now)))
            .collect();
        self.sent_usage_warnings
            .retain(|(id, period, _)| periods.contains(&(id.clone(), period.clone())));
        self.active_metered_blocks.clear();
        if !user_active {
            return;
        }
        let dt = mono_dt.clamp(0.0, MAX_TICK);
        let leads = self.warning_leads();
        let mut warnings = Vec::new();
        for b in &mut self.p.blocks {
            let limit = b.config.usage_limit_minutes as f64 * 60.0;
            let period = b.usage_period_key(now);
            let used =
                b.rt.usage_used
                    .get(&period)
                    .copied()
                    .unwrap_or(0.0)
                    .max(0.0);
            if !active_blocks.contains(&b.id)
                || !b.usage_limit_active()
                || self.was_enforcing.contains(&b.id)
                || self.was_on_break.contains(&b.id)
                || used >= limit
            {
                continue;
            }
            let sum = (used + dt).min(limit);
            if dt > 0.0 {
                self.stats_dirty = true;
                b.rt.usage_used.insert(period.clone(), sum);
                if b.config.lock == LockKind::Restart && b.rt.lock_boot_id.is_empty() {
                    b.rt.lock_boot_id.clone_from(&self.boot_id);
                }
                // Saved at the start, at the end and every 10 seconds, so that
                // it survives when the service ends suddenly.
                let tens = |secs: f64| (secs / 10.0).floor();
                self.runtime_dirty |= used == 0.0 || sum >= limit || tens(sum) > tens(used);
            }
            if sum >= limit {
                self.plan_dirty = true;
                continue;
            }
            self.active_metered_blocks.insert(b.id.clone());
            for &lead in &leads {
                let secs = lead as f64 * 60.0;
                let is_due = dt > 0.0
                    && limit > secs
                    && limit - sum <= secs
                    && limit - used > (secs - 60.0).max(0.0);
                let key = (b.id.clone(), period.clone(), lead);
                if is_due && self.sent_usage_warnings.insert(key) {
                    let minutes = b.config.effective_usage_limit_period_minutes();
                    let left = match minutes {
                        DEFAULT_USAGE_LIMIT_PERIOD_MINUTES => "of daily usage left",
                        _ => "of usage left in this period",
                    };
                    let body = format!("{} {left} before blocking starts.", minutes_text(lead));
                    warnings.push((b.id.clone(), b.config.name.clone(), body));
                }
            }
        }
        for (id, name, body) in warnings {
            let title = format!("{name} limit almost reached");
            self.push_block_event(now, "usage_warning", title, body, Some((&id, &name)));
        }
    }
}

/// Counts a blocked website for a day, on which only so many are told apart.
fn count_website(websites: &mut BTreeMap<String, u32>, domain: &str, count: u32) {
    if let Some(sum) = websites.get_mut(domain) {
        *sum = sum.saturating_add(count);
    } else if websites.len() < MAX_STATS_WEBSITES_PER_DAY {
        websites.insert(domain.into(), count);
    }
}

/// Sets what goes with a window that began, and resets it after one that ended.
fn sync_window_state(b: &mut Block, now: f64, boot: &str) {
    let window = b.window(now);
    let metering = b.usage_metering_protected(now);
    let is_locked = window.is_some() || (metering && b.config.lock == LockKind::Restart);
    let session_active = b.session_active(now);
    let rt = &mut b.rt;
    if is_locked && rt.lock_boot_id.is_empty() {
        rt.lock_boot_id = boot.into();
    }
    if let Some((start, _)) = window {
        let old = rt.pomodoro_override.filter(|_| !session_active);
        if let Some(old) = old {
            rt.pomodoro_override = None;
            if old != b.config.pomodoro_config() {
                rt.cycle_start = now;
            }
        }
        if !(start..=now).contains(&rt.cycle_start) {
            rt.cycle_start = start;
        }
        return;
    }
    if !metering {
        rt.lock_boot_id.clear();
        rt.exit_cooldowns.clear();
    }
    (rt.session_start, rt.session_until) = (0.0, 0.0);
    rt.cycle_start = 0.0;
    rt.pomodoro_override = None;
    rt.undo_grace_until = 0.0;
}

/// Tells about a cooldown unlock that can be confirmed now (once), and ends
/// one that wasn't confirmed in time or isn't needed any more.
fn advance_cooldown(
    b: &mut Block,
    locked: bool,
    now: f64,
    announced: &mut HashMap<String, i64>,
) -> Option<(&'static str, String, String)> {
    let ready_at = b.rt.cooldown_unlock_at;
    let end = ready_at + COOLDOWN_CLAIM_WINDOW;
    let pending = ready_at > 0.0 && locked && b.config.lock == LockKind::Cooldown;
    let name = &b.config.name;
    if !pending || now >= end {
        let title = format!("{name} unlock window expired");
        b.rt.clear_cooldown_unlock();
        announced.remove(&b.id);
        let body = "The 5-minute claim window ended and the block stayed locked.";
        return pending.then(|| ("cooldown_expired", title, body.into()));
    }
    let key = ready_at.round() as i64;
    if now < ready_at || announced.insert(b.id.clone(), key) == Some(key) {
        return None;
    }
    let body = format!(
        "The claim window is open for {} (until {}). Open Focus to confirm unlock.",
        seconds_text(end - now),
        format_time(end)
    );
    Some(("cooldown_ready", format!("{name} is ready to unlock"), body))
}

/// Resets a time that is over. Tells whether it was.
fn expire(ts: &mut f64, now: f64) -> bool {
    let is_over = *ts != 0.0 && *ts <= now;
    if is_over {
        *ts = 0.0;
    }
    is_over
}

/// Resets what is over in a block. Tells whether that can change the plan.
fn expire_timers(b: &mut Block, cutoff: &str, now: f64) -> bool {
    if !b.in_undo_grace(now) {
        b.rt.undo_grace_until = 0.0;
    }
    if !b.in_window(now) {
        b.rt.session_unlocked_until = 0.0;
    }
    let period = b.usage_period_key(now);
    let rt = &mut b.rt;
    if rt.pause_until != 0.0 && rt.pause_until <= now {
        if has_break_cooldown(b.config.lock) {
            let until = rt.pause_until + LOCKED_BREAK_COOLDOWN;
            rt.break_cooldown_until = rt.break_cooldown_until.max(until);
        }
        rt.end_pause();
    }
    expire(&mut rt.session_unlocked_until, now);
    expire(&mut rt.settings_unlocked_until, now);
    rt.exit_cooldowns.retain(|_, cd| cd.is_valid(now));
    rt.allowance_used.retain(|day, _| day.as_str() > cutoff);
    rt.usage_used
        .retain(|key, _| key.as_str() > cutoff || *key == period);
    expire(&mut rt.break_cooldown_until, now)
        | expire(&mut rt.schedule_paused_until, now)
        | expire(&mut rt.skip_until, now)
}

fn format_site_block_body(meta: Option<&BlockMeta>, now: f64) -> String {
    let Some(m) = meta else {
        return "Blocked by DeepWork.".into();
    };
    let mut text = format!("Blocked by “{}”", m.block_name);
    if let Some(until) = m.unblock_at.filter(|&u| u > now) {
        let left = format_duration(until - now);
        text += &format!(" · unblocks in {left} ({})", format_time(until));
    }
    if m.break_available {
        text += " · break available";
    }
    let message = m
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match message {
        Some(message) => format!("{text}\n{message}"),
        None => text,
    }
}

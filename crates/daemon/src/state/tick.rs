use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use deepwork_core::model::{
    Block, COOLDOWN_CLAIM_WINDOW, DAY, EXIT_COOLDOWN_GRACE, LockKind, MAX_WARNING_MINUTES,
    TimeZone, current_zone, minute_of_week_in, system_zone, today_key,
};
use deepwork_core::protocol::FREEZE_SESSION_BLOCK_ID;
use deepwork_core::{format_duration, format_time};

#[cfg(test)]
use crate::platform::BlockedWebsiteCounts;
use crate::platform::{AttributedBlockedWebsiteCounts, UserActivity, WindowClose};
use crate::webfilter::{BlockMeta, SiteBlockEvent};

use super::breaks::{LOCKED_BREAK_COOLDOWN, has_break_cooldown};
use super::{Daemon, MAX_STATS_WEBSITES_PER_DAY, Plan, minutes_text, seconds_text};

impl Daemon {
    /// Whether OS user activity (idle/screen-lock state) is needed on this tick:
    /// true when any block is enforcing, a freeze is active, or any usage-limited
    /// block is active.
    pub fn needs_user_activity(&self, now: f64) -> bool {
        if self.p.blocks.iter().any(Block::usage_limit_active) {
            return true;
        }
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        if self.effective_frozen_until_at(now, mow) > now {
            return true;
        }
        self.p
            .blocks
            .iter()
            .any(|b| b.enforcing_for_window(now, self.block_window_at(b, now, mow)))
    }

    /// Whether the user counts as active under the configured idle timeout.
    /// When the platform cannot report activity (`None`), defaults to active.
    pub fn is_user_active(&self, activity: Option<UserActivity>) -> bool {
        activity.is_none_or(|a| a.is_active(self.p.settings.idle_timeout_minutes))
    }

    /// Advance bookkeeping using the daemon's shared wall/monotonic clock baselines
    /// and the latest OS user-activity state.
    pub fn tick_clock(&mut self, wall: f64, mono: f64, user_active: bool) -> Arc<Plan> {
        let stats_mono_dt = self
            .last_tick_mono
            .map(|prev| (mono - prev).max(0.0))
            .unwrap_or(0.0);
        self.last_tick_mono = Some(mono);
        self.sync_clock_and_zone(wall, mono, system_zone());
        let clock_jumped = std::mem::take(&mut self.clock_jumped_since_tick);
        self.finish_tick(wall, stats_mono_dt, clock_jumped, user_active)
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
        self.follow_zone(now);
        self.finish_tick(now, mono_dt, clock_jumped, user_active)
    }

    fn finish_tick(
        &mut self,
        now: f64,
        mono_dt: f64,
        clock_jumped: bool,
        user_active: bool,
    ) -> Arc<Plan> {
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        let mut windows = std::mem::take(&mut self.tick_windows);
        windows.clear();
        windows.reserve(self.p.blocks.len());
        for b in &self.p.blocks {
            windows.push(self.block_window_at(b, now, mow));
        }
        if self.p.freeze_skip_until != 0.0 && self.p.freeze_skip_until <= now {
            self.p.freeze_skip_until = 0.0;
            self.runtime_dirty = true;
        }
        if self.p.freeze_exit_cooldown_until != 0.0
            && now > self.p.freeze_exit_cooldown_until + EXIT_COOLDOWN_GRACE
        {
            self.p.freeze_exit_cooldown_until = 0.0;
            self.runtime_dirty = true;
        }
        let frozen = self.effective_frozen_until_at(now, mow) > now;
        self.advance_blocks(now, mow, &zone, frozen, &windows);
        let plan = self.build_plan(now, mow, &zone, &windows);
        self.emit_warnings(now, clock_jumped, &zone, mow, &windows);
        self.tick_windows = windows;
        self.update_stats(now, mono_dt, plan.frozen, user_active);
        plan
    }

    fn advance_blocks(
        &mut self,
        now: f64,
        mow: f64,
        zone: &TimeZone,
        frozen: bool,
        windows: &[Option<(f64, f64)>],
    ) {
        let committed: Vec<bool> = self
            .p
            .blocks
            .iter()
            .zip(windows)
            .map(|(b, &window)| {
                let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, zone);
                self.commitment_locked_at(b, now, mow, zone, window.is_some(), in_undo_grace)
                    .is_some()
            })
            .collect();
        let boot = &self.boot_id;
        let compiled_schedules = &self.compiled_schedules;
        let cutoff = today_key(now - 8.0 * DAY);
        let mut cooldown_events: Vec<(&'static str, String, String)> = Vec::new();
        let mut config_changed = false;
        let mut timer_ctx = BlockTimerTickCtx {
            now,
            boot,
            cutoff: &cutoff,
            announced_cooldowns: &mut self.announced_cooldowns,
            cooldown_events: &mut cooldown_events,
        };
        for ((b, &window), commitment_locked) in
            self.p.blocks.iter_mut().zip(windows).zip(committed)
        {
            if b.config.one_off_sessions.iter().any(|s| s[1] <= now) {
                Arc::make_mut(&mut b.config)
                    .one_off_sessions
                    .retain(|s| s[1] > now);
                config_changed = true;
            }
            if sync_block_window_state(b, window, now, boot) {
                self.runtime_dirty = true;
            }
            if frozen {
                if !b.rt.exit_cooldowns.is_empty() {
                    b.rt.exit_cooldowns.clear();
                    self.runtime_dirty = true;
                }
                if b.clear_cooldown_unlock() {
                    timer_ctx.announced_cooldowns.remove(&b.id);
                    self.runtime_dirty = true;
                }
            }
            let in_undo_grace = compiled_schedules.get(&b.id).map_or_else(
                || b.in_undo_grace_in(now, zone),
                |c| b.in_undo_grace_at(now, c, mow, zone),
            );
            let flags = BlockLockFlags {
                in_window: window.is_some(),
                commitment_locked,
                in_undo_grace,
            };
            let (rt_dirty, plan_dirty) = expire_block_timers(b, flags, &mut timer_ctx);
            if rt_dirty {
                self.runtime_dirty = true;
            }
            if plan_dirty {
                self.plan_dirty = true;
            }
        }
        if config_changed {
            self.bump_config_version();
            self.config_dirty = true;
            self.plan_dirty = true;
        }
        for (kind, title, body) in cooldown_events {
            self.push_event(now, kind, title, body);
        }
    }

    fn update_stats(&mut self, now: f64, mono_dt: f64, frozen: bool, user_active: bool) {
        if user_active && (!self.was_enforcing.is_empty() || frozen) {
            let dt = mono_dt.clamp(0.0, 5.0);
            if dt > 0.0 {
                let active_ids: Vec<String> = self.was_enforcing.iter().cloned().collect();
                {
                    let day = self.day(now);
                    day.focus_seconds += dt;
                    for id in &active_ids {
                        day.blocks.entry(id.clone()).or_default().focus_seconds += dt;
                    }
                    if frozen {
                        day.blocks
                            .entry(FREEZE_SESSION_BLOCK_ID.to_string())
                            .or_default()
                            .focus_seconds += dt;
                    }
                }
                for id in &active_ids {
                    self.add_session_focus(id, dt);
                }
                if frozen {
                    self.add_session_focus(FREEZE_SESSION_BLOCK_ID, dt);
                }
                self.stats_dirty = true;
            }
        }
        if self.p.stats.len() > 400 {
            let cutoff = today_key(now - 400.0 * DAY);
            let before = self.p.stats.len();
            self.p.stats.retain(|k, _| *k > cutoff);
            if self.p.stats.len() != before {
                self.stats_dirty = true;
            }
        }
    }

    fn resolve_block_id_for_kill(&self, block_name: &str) -> Option<String> {
        self.p
            .blocks
            .iter()
            .find(|b| b.config.name == block_name && self.was_enforcing.contains(&b.id))
            .or_else(|| self.p.blocks.iter().find(|b| b.config.name == block_name))
            .or_else(|| self.p.blocks.iter().find(|b| b.id == block_name))
            .map(|b| b.id.clone())
    }

    pub fn record_kills(&mut self, now: f64, kills: Vec<(String, String)>) {
        for (app, block) in kills {
            let block_id = self.resolve_block_id_for_kill(&block);
            {
                let day = self.day(now);
                day.blocked_apps += 1;
                *day.apps.entry(app.clone()).or_default() += 1;
                if let Some(ref bid) = block_id {
                    let bday = day.blocks.entry(bid.clone()).or_default();
                    bday.blocked_apps += 1;
                    *bday.apps.entry(app.clone()).or_default() += 1;
                }
            }
            if let Some(ref bid) = block_id {
                self.add_session_blocked(bid, 1);
            }
            self.push_event(
                now,
                "app_blocked",
                format!("{app} is blocked"),
                format!("Blocked by “{block}”"),
            );
            self.runtime_dirty = true;
        }
    }

    pub fn record_site_blocks(&mut self, now: f64, blocks: Vec<SiteBlockEvent>) {
        for ev in blocks {
            if self.was_rendered_by_extension(&ev.host, now) {
                continue;
            }
            let title = format!("{} is blocked", ev.host);
            let body = format_site_block_body(ev.meta.as_ref(), now);
            self.push_event(now, "site_blocked", title, body);
        }
    }

    pub fn record_window_closes(&mut self, now: f64, closes: Vec<WindowClose>) {
        for ev in closes {
            self.push_event(
                now,
                "window_blocked",
                format!("Closed “{}”", ev.title),
                format!("Matched “{}” in “{}”", ev.rule, ev.block),
            );
        }
    }

    #[cfg(test)]
    pub fn record_website_blocks(&mut self, now: f64, blocks: BlockedWebsiteCounts) {
        if blocks.is_empty() {
            return;
        }
        let attributed = AttributedBlockedWebsiteCounts {
            domains: blocks
                .domains
                .into_iter()
                .map(|(domain, count)| ((domain, None), count))
                .collect(),
            overflow: blocks.overflow,
            overflow_by_block: BTreeMap::new(),
        };
        self.record_website_blocks_attributed(now, attributed);
    }

    pub fn record_website_blocks_attributed(
        &mut self,
        now: f64,
        blocks: AttributedBlockedWebsiteCounts,
    ) {
        let mut recorded = false;
        let mut session_increments: BTreeMap<String, u32> = BTreeMap::new();
        for ((domain, block_id), count) in blocks.domains {
            if count == 0 {
                continue;
            }
            let day = self.day(now);
            day.blocked_websites = day.blocked_websites.saturating_add(count);
            if let Some(existing) = day.websites.get_mut(&domain) {
                *existing = existing.saturating_add(count);
            } else if day.websites.len() < MAX_STATS_WEBSITES_PER_DAY {
                day.websites.insert(domain.clone(), count);
            }
            if let Some(bid) = block_id.filter(|id| !id.is_empty()) {
                let bday = day.blocks.entry(bid.clone()).or_default();
                bday.blocked_websites = bday.blocked_websites.saturating_add(count);
                if let Some(existing) = bday.websites.get_mut(&domain) {
                    *existing = existing.saturating_add(count);
                } else if bday.websites.len() < MAX_STATS_WEBSITES_PER_DAY {
                    bday.websites.insert(domain, count);
                }
                let entry = session_increments.entry(bid).or_default();
                *entry = entry.saturating_add(count);
            }
            recorded = true;
        }
        if blocks.overflow > 0 {
            let day = self.day(now);
            day.blocked_websites = day.blocked_websites.saturating_add(blocks.overflow);
            recorded = true;
        }
        for (bid, count) in blocks.overflow_by_block {
            if count == 0 || bid.is_empty() {
                continue;
            }
            let day = self.day(now);
            let bday = day.blocks.entry(bid.clone()).or_default();
            bday.blocked_websites = bday.blocked_websites.saturating_add(count);
            let entry = session_increments.entry(bid).or_default();
            *entry = entry.saturating_add(count);
            recorded = true;
        }
        for (bid, count) in session_increments {
            self.add_session_blocked(&bid, count);
        }
        if recorded {
            self.stats_dirty = true;
        }
    }

    /// Record metered active app/website usage observed during the latest tick.
    ///
    /// Uses a bounded monotonic delta (`0..=5s`) so system sleep or clock jumps
    /// cannot drain a user's daily quota in a single tick.
    #[cfg(test)]
    pub fn record_metered_usage(&mut self, now: f64, mono_dt: f64, active_blocks: HashSet<String>) {
        self.record_metered_usage_with_activity(now, mono_dt, active_blocks, true);
    }

    /// Record metered active app/website usage observed during the latest tick,
    /// pausing accounting while the user is idle or the session is locked.
    pub fn record_metered_usage_with_activity(
        &mut self,
        now: f64,
        mono_dt: f64,
        active_blocks: HashSet<String>,
        user_active: bool,
    ) {
        let zone = current_zone();
        let active_period_keys: HashSet<(String, String)> = self
            .p
            .blocks
            .iter()
            .map(|b| (b.id.clone(), b.usage_period_key_in(now, &zone)))
            .collect();
        self.sent_usage_warnings
            .retain(|(id, key, _)| active_period_keys.contains(&(id.clone(), key.clone())));
        if !user_active {
            self.active_metered_blocks.clear();
            return;
        }
        let dt = mono_dt.clamp(0.0, 5.0);

        let mut actively_metering = HashSet::new();
        let mut pending_warnings: Vec<UsageWarning> = Vec::new();
        let warning_minutes = self.p.settings.warning_minutes.clone();

        for b in &mut self.p.blocks {
            if !b.usage_limit_active()
                || self.was_enforcing.contains(&b.id)
                || self.was_on_break.contains(&b.id)
                || !active_blocks.contains(&b.id)
            {
                continue;
            }
            let period_key = b.usage_period_key_in(now, &zone);
            let update = accumulate_metered_usage(b, &period_key, dt, &self.boot_id);
            if update.actively_metering {
                actively_metering.insert(b.id.clone());
            }
            self.stats_dirty |= update.stats_dirty;
            self.runtime_dirty |= update.runtime_dirty;
            self.plan_dirty |= update.plan_dirty;
            if let Some(transition) = update.transition {
                collect_usage_warnings(
                    b,
                    &period_key,
                    transition,
                    &warning_minutes,
                    &mut self.sent_usage_warnings,
                    &mut pending_warnings,
                );
            }
        }

        self.active_metered_blocks = actively_metering;
        self.emit_usage_warnings(now, pending_warnings);
    }

    fn emit_usage_warnings(&mut self, now: f64, pending_warnings: Vec<UsageWarning>) {
        for UsageWarning {
            block_id,
            name,
            lead,
            period_minutes,
        } in pending_warnings
        {
            let mins = minutes_text(lead);
            let body = if period_minutes == deepwork_core::model::DEFAULT_USAGE_LIMIT_PERIOD_MINUTES
            {
                format!("{mins} of daily usage left before blocking starts.")
            } else {
                format!("{mins} of usage left in this period before blocking starts.")
            };
            self.push_block_event(
                now,
                "usage_warning",
                format!("{name} limit almost reached"),
                body,
                Some(block_id),
                Some(name),
            );
        }
    }
}

#[derive(Default)]
struct UsageAccumulation {
    actively_metering: bool,
    stats_dirty: bool,
    runtime_dirty: bool,
    plan_dirty: bool,
    transition: Option<(f64, f64, f64)>,
}

fn accumulate_metered_usage(
    b: &mut Block,
    today: &str,
    dt: f64,
    boot_id: &str,
) -> UsageAccumulation {
    let limit_secs = b.config.usage_limit_minutes as f64 * 60.0;
    let prev = b.rt.usage_used.get(today).copied().unwrap_or(0.0).max(0.0);
    if prev >= limit_secs {
        return UsageAccumulation::default();
    }
    if dt <= 0.0 {
        return UsageAccumulation {
            actively_metering: true,
            ..UsageAccumulation::default()
        };
    }

    let next = (prev + dt).min(limit_secs);
    b.rt.usage_used.insert(today.to_string(), next);

    let mut runtime_dirty = false;
    if prev == 0.0 && next > 0.0 {
        if b.config.lock == LockKind::Restart && b.rt.lock_boot_id.is_empty() {
            b.rt.lock_boot_id = boot_id.to_string();
        }
        runtime_dirty = true;
    }

    // Persist immediately on exhaustion or every 10-second boundary so
    // usage survives sudden daemon restarts.
    if next >= limit_secs || (next / 10.0).floor() > (prev / 10.0).floor() {
        runtime_dirty = true;
    }
    if next >= limit_secs {
        return UsageAccumulation {
            actively_metering: false,
            stats_dirty: true,
            runtime_dirty,
            plan_dirty: true,
            transition: None,
        };
    }

    UsageAccumulation {
        actively_metering: true,
        stats_dirty: true,
        runtime_dirty,
        plan_dirty: false,
        transition: Some((prev, next, limit_secs)),
    }
}

struct UsageWarning {
    block_id: String,
    name: String,
    lead: u32,
    period_minutes: u32,
}

fn collect_usage_warnings(
    b: &Block,
    period_key: &str,
    transition: (f64, f64, f64),
    warning_minutes: &[u32],
    sent_usage_warnings: &mut HashSet<(String, String, u32)>,
    pending_warnings: &mut Vec<UsageWarning>,
) {
    let (prev, next, limit_secs) = transition;
    let prev_left = limit_secs - prev;
    let next_left = limit_secs - next;
    let period_minutes = b.config.effective_usage_limit_period_minutes();
    for &lead in warning_minutes {
        if lead == 0 || lead > MAX_WARNING_MINUTES {
            continue;
        }
        let lead_secs = lead as f64 * 60.0;
        if limit_secs > lead_secs
            && next_left <= lead_secs
            && prev_left > (lead_secs - 60.0).max(0.0)
            && sent_usage_warnings.insert((b.id.clone(), period_key.to_string(), lead))
        {
            pending_warnings.push(UsageWarning {
                block_id: b.id.clone(),
                name: b.config.name.clone(),
                lead,
                period_minutes,
            });
        }
    }
}

fn sync_block_window_state(
    b: &mut Block,
    window: Option<(f64, f64)>,
    now: f64,
    boot: &str,
) -> bool {
    let mut dirty = false;
    let metering_protected = b.usage_metering_protected(now);
    if let Some((start, _)) = window {
        if b.rt.lock_boot_id.is_empty() {
            b.rt.lock_boot_id = boot.to_string();
            dirty = true;
        }
        if !b.session_active(now)
            && let Some(ov) = b.rt.pomodoro_override.take()
        {
            if ov != b.config.pomodoro_config() {
                b.rt.cycle_start = now;
            }
            dirty = true;
        }
        if !(start..=now).contains(&b.rt.cycle_start) {
            b.rt.cycle_start = start;
            dirty = true;
        }
    } else {
        if metering_protected && b.config.lock == LockKind::Restart && b.rt.lock_boot_id.is_empty()
        {
            b.rt.lock_boot_id = boot.to_string();
            dirty = true;
        }
        if !metering_protected && !b.rt.lock_boot_id.is_empty() {
            b.rt.lock_boot_id.clear();
            dirty = true;
        }
        if !metering_protected && !b.rt.exit_cooldowns.is_empty() {
            b.rt.exit_cooldowns.clear();
            dirty = true;
        }
        if b.rt.session_until != 0.0
            || b.rt.session_start != 0.0
            || b.rt.cycle_start != 0.0
            || b.rt.pomodoro_override.is_some()
            || b.rt.undo_grace_until != 0.0
        {
            b.rt.session_until = 0.0;
            b.rt.session_start = 0.0;
            b.rt.cycle_start = 0.0;
            b.rt.pomodoro_override = None;
            b.rt.undo_grace_until = 0.0;
            dirty = true;
        }
    }
    dirty
}

struct BlockTimerTickCtx<'a> {
    now: f64,
    boot: &'a str,
    cutoff: &'a str,
    announced_cooldowns: &'a mut HashMap<String, i64>,
    cooldown_events: &'a mut Vec<(&'static str, String, String)>,
}

#[derive(Clone, Copy)]
struct BlockLockFlags {
    in_window: bool,
    commitment_locked: bool,
    in_undo_grace: bool,
}

fn advance_cooldown_claim(
    b: &mut Block,
    flags: BlockLockFlags,
    ctx: &mut BlockTimerTickCtx<'_>,
) -> bool {
    if b.rt.cooldown_unlock_at <= 0.0 {
        ctx.announced_cooldowns.remove(&b.id);
        return b.clear_cooldown_unlock();
    }
    let still_locked = b.locked_for_window(ctx.now, ctx.boot, flags.in_window, flags.in_undo_grace)
        || flags.commitment_locked;
    if !still_locked || b.config.lock != LockKind::Cooldown {
        b.clear_cooldown_unlock();
        ctx.announced_cooldowns.remove(&b.id);
        return true;
    }
    if ctx.now >= b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW {
        b.clear_cooldown_unlock();
        ctx.announced_cooldowns.remove(&b.id);
        ctx.cooldown_events.push((
            "cooldown_expired",
            format!("{} unlock window expired", b.config.name),
            "The 5-minute claim window ended and the block stayed locked.".into(),
        ));
        return true;
    }
    if ctx.now >= b.rt.cooldown_unlock_at {
        let unlock_key = b.rt.cooldown_unlock_at.round() as i64;
        if ctx.announced_cooldowns.get(&b.id) != Some(&unlock_key) {
            ctx.announced_cooldowns.insert(b.id.clone(), unlock_key);
            let claim_end = b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW;
            ctx.cooldown_events.push((
                "cooldown_ready",
                format!("{} is ready to unlock", b.config.name),
                format_cooldown_ready_body(claim_end, ctx.now),
            ));
        }
    }
    false
}

fn expire_break_pause(b: &mut Block, now: f64) -> bool {
    if b.rt.pause_until == 0.0 || b.rt.pause_until > now {
        return false;
    }
    if has_break_cooldown(b.config.lock) {
        let until = b.rt.pause_until + LOCKED_BREAK_COOLDOWN;
        if until > now {
            b.rt.break_cooldown_until = b.rt.break_cooldown_until.max(until);
        }
    }
    b.rt.pause_until = 0.0;
    b.rt.pause_grant = 0.0;
    b.rt.pause_key.clear();
    true
}

fn expire_timestamp(ts: &mut f64, now: f64) -> bool {
    if *ts != 0.0 && *ts <= now {
        *ts = 0.0;
        true
    } else {
        false
    }
}

fn expire_block_timers(
    b: &mut Block,
    flags: BlockLockFlags,
    ctx: &mut BlockTimerTickCtx<'_>,
) -> (bool, bool) {
    let mut runtime_dirty = false;
    let mut plan_dirty = false;
    let now = ctx.now;
    if b.rt.undo_grace_until != 0.0 && !flags.in_undo_grace {
        b.rt.undo_grace_until = 0.0;
        runtime_dirty = true;
    }
    if advance_cooldown_claim(b, flags, ctx) {
        runtime_dirty = true;
    }
    if b.rt.session_unlocked_until != 0.0
        && (b.rt.session_unlocked_until <= now || !flags.in_window)
    {
        b.rt.session_unlocked_until = 0.0;
        runtime_dirty = true;
    }
    if expire_timestamp(&mut b.rt.settings_unlocked_until, now) {
        runtime_dirty = true;
    }
    if !b.rt.exit_cooldowns.is_empty() {
        let before = b.rt.exit_cooldowns.len();
        b.rt.exit_cooldowns.retain(|_, cd| cd.is_valid(now));
        if b.rt.exit_cooldowns.len() != before {
            runtime_dirty = true;
        }
    }
    if expire_break_pause(b, now) {
        runtime_dirty = true;
    }
    if expire_timestamp(&mut b.rt.break_cooldown_until, now) {
        runtime_dirty = true;
        plan_dirty = true;
    }
    if expire_timestamp(&mut b.rt.schedule_paused_until, now) {
        runtime_dirty = true;
        plan_dirty = true;
    }
    if expire_timestamp(&mut b.rt.skip_until, now) {
        runtime_dirty = true;
        plan_dirty = true;
    }
    b.rt.allowance_used.retain(|k, _| k.as_str() > ctx.cutoff);
    let before_usage = b.rt.usage_used.len();
    let active_period_key = b.usage_period_key_in(now, &current_zone());
    b.rt.usage_used
        .retain(|k, _| k.as_str() > ctx.cutoff || k == &active_period_key);
    if b.rt.usage_used.len() != before_usage {
        runtime_dirty = true;
    }
    (runtime_dirty, plan_dirty)
}

fn format_cooldown_ready_body(claim_end: f64, now: f64) -> String {
    let rem = seconds_text(claim_end - now);
    let at = format_time(claim_end);
    if at.is_empty() {
        format!("The claim window is open for {rem}. Open Focus to confirm unlock.")
    } else {
        format!("The claim window is open for {rem} (until {at}). Open Focus to confirm unlock.")
    }
}

fn format_site_block_body(meta: Option<&BlockMeta>, now: f64) -> String {
    let Some(m) = meta else {
        return "Blocked by DeepWork.".into();
    };
    let mut parts = vec![format!("Blocked by “{}”", m.block_name)];
    if let Some(until) = m.unblock_at.filter(|&u| u > now) {
        let rem = format_duration(until - now);
        let at = format_time(until);
        if at.is_empty() {
            parts.push(format!("unblocks in {rem}"));
        } else {
            parts.push(format!("unblocks in {rem} ({at})"));
        }
    }
    if m.break_available {
        parts.push("break available".into());
    }
    let summary = parts.join(" · ");
    match m
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(msg) => format!("{summary}\n{msg}"),
        None => summary,
    }
}

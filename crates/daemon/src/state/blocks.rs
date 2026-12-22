use std::sync::Arc;

use deepwork_core::format_time;
use deepwork_core::model::{
    AppMode, Block, BlockConfig, CompiledSchedule, DAY, EXIT_COOLDOWN_GRACE, EXIT_COOLDOWN_SECONDS,
    ExitCooldown, ExitCooldownAction, HARDCORE_BREAK, LockKind, MAX_HARDCORE_SECONDS,
    MAX_ONE_OFF_SESSIONS, MAX_SCHEDULE_PAUSE_DAYS, MAX_SCHEDULE_PAUSE_SECONDS, MAX_WARNING_MINUTES,
    PomodoroOverride, STRICT_UNDO_GRACE, Settings, TimeZone, WebsiteMode, current_zone,
    freeze_schedule_weakening, minute_of_week_in, normalize_one_off_sessions, pomodoro_weakened,
    schedule_window_in, settings_weakening, validate_config_with_lists_at, validate_settings,
    weakening_reasons_with,
};
use deepwork_core::protocol::ErrorCode;

use super::warnings::WarningKind;
use super::{
    Daemon, MAX_BLOCKS, MAX_FREEZE_MINUTES, MAX_SESSION_MINUTES, MAX_TOTAL_WEBSITES, R,
    RequestError, join_human, seconds_text,
};

/// Minimum lead time (minutes) before a scheduled freeze starts during which
/// weakening or skipping the freeze schedule requires an exit cooldown.
const MIN_FREEZE_GUARD_MINUTES: u32 = 15;

pub(super) struct BlockConfigTransition {
    pub(super) runtime_changed: bool,
    pub(super) challenge_invalidated: bool,
    pub(super) left_random_lock: bool,
    pub(super) left_cooldown_lock: bool,
}

pub(super) fn apply_block_config_transition(
    b: &mut Block,
    new: BlockConfig,
    boot: String,
    now: f64,
) -> BlockConfigTransition {
    if new.lock != LockKind::Password {
        b.password_hash.clear();
    }
    let mut runtime_changed = false;
    if new.lock != LockKind::None && !b.rt.exit_cooldowns.is_empty() {
        b.rt.exit_cooldowns.clear();
        runtime_changed = true;
    }
    if new.lock != LockKind::Cooldown && b.rt.cooldown_unlock_at != 0.0 {
        b.rt.cooldown_unlock_at = 0.0;
        runtime_changed = true;
    }
    // (Re)starting or extending a protection ties a restart lock to this boot.
    if new.protect_until > now && new.protect_until != b.config.protect_until {
        b.rt.protect_boot_id = boot;
        runtime_changed = true;
    }
    // Breaks keep the rhythm they had, even if the window now starts
    // earlier. A new rhythm starts now, with focus: picked up halfway, it
    // could land straight in a break.
    if let Some((start, _)) = b.window(now) {
        let same = b.session_active(now) && b.rt.pomodoro_override.is_some()
            || b.config.pomodoro_config() == new.pomodoro_config();
        let next_cycle_start = if !same {
            now
        } else if (start..=now).contains(&b.rt.cycle_start) {
            b.rt.cycle_start
        } else {
            start
        };
        if b.rt.cycle_start != next_cycle_start {
            b.rt.cycle_start = next_cycle_start;
            runtime_changed = true;
        }
    }
    let challenge_invalidated =
        new.lock != LockKind::Random || new.random_length != b.config.random_length;
    let left_random_lock = new.lock != LockKind::Random;
    let left_cooldown_lock = new.lock != LockKind::Cooldown;
    b.config = Arc::new(new);
    BlockConfigTransition {
        runtime_changed,
        challenge_invalidated,
        left_random_lock,
        left_cooldown_lock,
    }
}

pub(super) fn check_protection(cfg: &BlockConfig, now: f64) -> R<()> {
    if cfg.protect_until > now && cfg.lock == LockKind::None {
        return Err("Choose a lock type to protect the settings until a date".into());
    }
    Ok(())
}

pub(super) fn locked_weakening_error(cfg: &BlockConfig, reasons: &[&str]) -> RequestError {
    let allowed_edits = match (cfg.website_mode, cfg.app_mode) {
        (WebsiteMode::Block, AppMode::Block) => {
            "You can still add websites, apps or schedule time."
        }
        (WebsiteMode::Block, AppMode::Allow) => {
            "You can still add websites or schedule time, or remove allowed apps."
        }
        (WebsiteMode::Allow, AppMode::Block) => {
            "You can still add apps or schedule time, or remove allowed websites."
        }
        (WebsiteMode::Allow, AppMode::Allow) => {
            "You can still add schedule time, or remove allowed websites or apps."
        }
    };
    RequestError::new(
        ErrorCode::Locked,
        format!(
            "“{}” is locked, so you can't {}. {allowed_edits}",
            cfg.name,
            join_human(reasons)
        ),
    )
}

pub(super) fn commitment_locked_error(
    cfg: &BlockConfig,
    action: &str,
    start: f64,
    now: f64,
) -> RequestError {
    let at = format_time(start);
    let in_text = seconds_text((start - now).max(1.0));
    let when = if at.is_empty() {
        format!("in {in_text}")
    } else {
        format!("at {at} (in {in_text})")
    };
    let msg = if cfg.lock.is_strict() {
        format!(
            "“{}” starts {when} and is committed, so it can't be {action}.",
            cfg.name
        )
    } else if cfg.lock == LockKind::Restart {
        format!(
            "“{}” starts {when} and is committed until you restart your computer.",
            cfg.name
        )
    } else {
        format!(
            "“{}” starts {when} and is committed. Unlock its settings first.",
            cfg.name
        )
    };
    RequestError::new(ErrorCode::Locked, msg)
}

pub(super) fn commitment_weakening_error(
    cfg: &BlockConfig,
    reasons: &[&str],
    start: f64,
    now: f64,
) -> RequestError {
    let at = format_time(start);
    let in_text = seconds_text((start - now).max(1.0));
    let when = if at.is_empty() {
        format!("in {in_text}")
    } else {
        format!("at {at} (in {in_text})")
    };
    let suffix = if cfg.lock.is_strict() {
        "Wait until the scheduled window ends."
    } else if cfg.lock == LockKind::Restart {
        "It unlocks after you restart your computer."
    } else {
        "Unlock its settings first."
    };
    RequestError::new(
        ErrorCode::Locked,
        format!(
            "“{}” starts {when} and is committed, so you can't {}. {suffix}",
            cfg.name,
            join_human(reasons)
        ),
    )
}

impl Daemon {
    /// Refuse what this OS can't enforce. A block keeps a lock or rules it already
    /// had (e.g. state copied from another machine or switched to Wayland).
    pub(super) fn check_supported(
        &self,
        cfg: &BlockConfig,
        old_lock: Option<LockKind>,
        old_website_mode: Option<WebsiteMode>,
        old_app_mode: Option<AppMode>,
        old_usage_limit_enabled: Option<bool>,
        old_window_titles: Option<&[String]>,
    ) -> R<()> {
        if !self.caps.supports_lock(cfg.lock) && old_lock != Some(cfg.lock) {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "The “{}” lock isn't available on {} yet",
                    cfg.lock.label(),
                    self.caps.os
                ),
            ));
        }
        if cfg.website_mode == WebsiteMode::Allow
            && !self.caps.website_allowlist
            && old_website_mode != Some(WebsiteMode::Allow)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "Blocking all websites except some isn't available on {} yet",
                    self.caps.os
                ),
            ));
        }
        if cfg.app_mode == AppMode::Allow
            && !self.caps.app_allowlist
            && old_app_mode != Some(AppMode::Allow)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "Blocking all applications but some isn't available on {} yet",
                    self.caps.os
                ),
            ));
        }
        if !cfg.apps.is_empty() && !self.caps.apps {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "Blocking applications isn't available on {} yet",
                    self.caps.os
                ),
            ));
        }
        if !cfg.window_titles.is_empty() && !self.caps.window_titles {
            let adds_new = match old_window_titles {
                Some(old) => cfg
                    .window_titles
                    .iter()
                    .any(|t| !old.iter().any(|o| o.eq_ignore_ascii_case(t))),
                None => true,
            };
            if adds_new {
                return Err(RequestError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "Blocking by window title isn't available on {} in this session",
                        self.caps.os
                    ),
                ));
            }
        }
        if (!cfg.websites.is_empty() || !cfg.website_exceptions.is_empty())
            && !self.caps.websites
            && !(cfg.website_mode == WebsiteMode::Allow && self.caps.website_allowlist)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Blocking websites isn't available on {} yet", self.caps.os),
            ));
        }
        if cfg.usage_limit_enabled
            && cfg.usage_limit_minutes > 0
            && old_usage_limit_enabled != Some(true)
        {
            let has_websites = !cfg.effective_websites_with(&self.p.custom_lists).is_empty()
                || cfg.allowed_websites().is_some();
            let has_apps = !cfg.effective_apps().is_empty() || cfg.allowed_apps().is_some();
            if !self.caps.apps && !self.caps.https_filter {
                return Err(RequestError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "Automatic daily usage limits aren't available on {} yet",
                        self.caps.os
                    ),
                ));
            }
            if has_websites && !has_apps && !self.caps.https_filter {
                return Err(RequestError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "Automatic website usage limits require the HTTPS filter, which isn't available on {} yet",
                        self.caps.os
                    ),
                ));
            }
            if has_apps && !has_websites && !self.caps.apps {
                return Err(RequestError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "Automatic app usage limits aren't available on {} yet",
                        self.caps.os
                    ),
                ));
            }
        }
        Ok(())
    }

    fn check_total_websites(&self, id: Option<&str>, new_count: usize) -> R<()> {
        if let Some(id) = id {
            let Some(old) = self.p.blocks.iter().find(|b| b.id == id) else {
                return Ok(());
            };
            // Never block updates that keep or reduce a block's website count,
            // e.g. on an existing state file that already exceeds the cap.
            if new_count <= old.config.websites.len() + old.config.website_exceptions.len() {
                return Ok(());
            }
        } else if new_count == 0 {
            return Ok(());
        }
        let other: usize = self
            .p
            .blocks
            .iter()
            .filter(|b| Some(b.id.as_str()) != id)
            .map(|b| b.config.websites.len() + b.config.website_exceptions.len())
            .sum();
        let custom_list_sites: usize = self.p.custom_lists.iter().map(|l| l.websites.len()).sum();
        let total = other
            .saturating_add(custom_list_sites)
            .saturating_add(new_count);
        if total > MAX_TOTAL_WEBSITES {
            return Err(format!(
                "All blocks and custom lists together can hold at most {MAX_TOTAL_WEBSITES} websites \
                 (this would bring the total to {total})"
            )
            .into());
        }
        Ok(())
    }

    pub(super) fn create(
        &mut self,
        config: BlockConfig,
        password_hash: Option<String>,
        now: f64,
    ) -> R<String> {
        if self.p.blocks.len() >= MAX_BLOCKS {
            return Err(format!("There can be at most {MAX_BLOCKS} blocks").into());
        }
        let config =
            validate_config_with_lists_at(config, &self.p.custom_lists, now).map_err(|e| e.0)?;
        self.check_total_websites(
            None,
            config.websites.len() + config.website_exceptions.len(),
        )?;
        check_protection(&config, now)?;
        self.check_supported(&config, None, None, None, None, None)?;
        self.check_hardcore(None, &config)?;
        let mut b = Block::new(config);
        if let Some((start, end)) = b.hardcore_until(now).and_then(|_| b.window(now)) {
            self.check_hardcore_length(&b.config.name, start, end, now)?;
        }
        let has_protect_boot = b.config.protect_until > now;
        if has_protect_boot {
            b.rt.protect_boot_id = self.boot_id.clone();
        }
        match password_hash.filter(|h| !h.is_empty()) {
            Some(hash) => b.password_hash = hash,
            None if b.config.lock == LockKind::Password => {
                return Err("A password lock needs a password".into());
            }
            None => {}
        }
        let id = b.id.clone();
        let counts = (
            b.config.effective_websites_with(&self.p.custom_lists).len(),
            b.config.effective_apps().len(),
        );
        let compiled = CompiledSchedule::new(&b.config.schedule);
        self.p.blocks.push(b);
        self.block_counts.insert(id.clone(), counts);
        self.compiled_schedules.insert(id.clone(), compiled);
        self.bump_config_version();
        self.config_dirty = true;
        if has_protect_boot {
            self.runtime_dirty = true;
        }
        self.plan_dirty = true;
        Ok(id)
    }

    pub(super) fn update(
        &mut self,
        id: &str,
        config: BlockConfig,
        password_hash: Option<String>,
        now: f64,
    ) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let new =
            validate_config_with_lists_at(config, &self.p.custom_lists, now).map_err(|e| e.0)?;
        self.check_total_websites(Some(id), new.websites.len() + new.website_exceptions.len())?;
        check_protection(&new, now)?;
        // Websites this adds to a locked block go behind the ones it has,
        // even before the next tick.
        self.order_locked_sites(now);
        let old = self.p.blocks.iter().find(|b| b.id == id);
        let old_lock = old.map(|b| b.config.lock);
        let old_website_mode = old.map(|b| b.config.website_mode);
        let old_app_mode = old.map(|b| b.config.app_mode);
        let old_usage_limit_enabled = old.map(|b| b.config.usage_limit_enabled);
        let old_window_titles = old.map(|b| b.config.window_titles.as_slice());
        self.check_supported(
            &new,
            old_lock,
            old_website_mode,
            old_app_mode,
            old_usage_limit_enabled,
            old_window_titles,
        )?;
        self.check_hardcore(Some(id), &new)?;
        self.check_hardcore_update_length(id, &new, now)?;
        let password_hash = password_hash.filter(|h| !h.is_empty());
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let (base_settings_locked, commitment_start, unlocked_active, reasons, needs_pw, old_cfg) = {
            let custom_lists = &self.p.custom_lists;
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            let base_settings_locked =
                b.settings_locked_for_window(now, &boot, in_window, in_undo_grace);
            let commitment_start =
                self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace);
            let settings_locked = base_settings_locked || commitment_start.is_some();
            let unlocked_active =
                b.config.lock == LockKind::None && (in_window || b.usage_metering_protected(now));
            let mut reasons = if settings_locked || unlocked_active {
                weakening_reasons_with(
                    &b.config,
                    &new,
                    custom_lists,
                    custom_lists,
                    password_hash.is_some(),
                )
            } else {
                Vec::new()
            };
            if settings_locked {
                if new.block_message != b.config.block_message {
                    reasons.push("change the block message");
                }
                if new.redirect_url != b.config.redirect_url {
                    reasons.push("change the redirect URL");
                }
            }
            let needs_pw = new.lock == LockKind::Password
                && password_hash.is_none()
                && b.password_hash.is_empty();
            (
                base_settings_locked,
                commitment_start,
                unlocked_active,
                reasons,
                needs_pw,
                Arc::clone(&b.config),
            )
        };
        if !reasons.is_empty() {
            if base_settings_locked {
                return Err(locked_weakening_error(&old_cfg, &reasons));
            }
            if let Some(start) = commitment_start {
                return Err(commitment_weakening_error(&old_cfg, &reasons, start, now));
            }
        }
        if needs_pw {
            return Err("A password lock needs a password".into());
        }
        if unlocked_active && !reasons.is_empty() {
            self.require_exit_cooldown(id, ExitCooldownAction::Update, "Weakening", now)?;
        }
        self.apply_block_update(id, new, password_hash, boot, now)
    }

    fn check_hardcore_update_length(&self, id: &str, new: &BlockConfig, now: f64) -> R<()> {
        // Turning a running block hardcore, or making its window longer,
        // must stay within the hardcore limit too.
        if new.lock == LockKind::Hardcore
            && let Some(old) = self.p.blocks.iter().find(|b| b.id == id)
        {
            let mut probe = old.clone();
            probe.config = Arc::new(new.clone());
            if let Some((start, end)) = probe.window(now)
                && end > old.hardcore_until(now).unwrap_or(0.0)
            {
                self.check_hardcore_length(&new.name, start, end, now)?;
            }
        }
        Ok(())
    }

    fn apply_block_update(
        &mut self,
        id: &str,
        new: BlockConfig,
        password_hash: Option<String>,
        boot: String,
        now: f64,
    ) -> R<()> {
        let counts = (
            new.effective_websites_with(&self.p.custom_lists).len(),
            new.effective_apps().len(),
        );
        let compiled = CompiledSchedule::new(&new.schedule);
        let clear_guesses = password_hash.is_some() || new.lock != LockKind::Password;
        let b = self.block_mut(id)?;
        if let Some(hash) = password_hash {
            b.password_hash = hash;
        }
        let transition = apply_block_config_transition(b, new, boot, now);
        let mut runtime_changed = transition.runtime_changed;
        if transition.challenge_invalidated {
            self.challenges.remove(id);
        }
        if transition.left_random_lock {
            self.random_backoff.remove(id);
            self.challenge_requests.remove(id);
        }
        if transition.left_cooldown_lock {
            self.announced_cooldowns.remove(id);
        }
        if clear_guesses && self.p.guesses.remove(id).is_some() {
            runtime_changed = true;
        }
        self.block_counts.insert(id.to_string(), counts);
        self.compiled_schedules.insert(id.to_string(), compiled);
        self.bump_config_version();
        self.config_dirty = true;
        if runtime_changed {
            self.runtime_dirty = true;
        }
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn require_exit_cooldown(
        &mut self,
        id: &str,
        action: ExitCooldownAction,
        verb: &str,
        now: f64,
    ) -> R<()> {
        let b = self.block_mut(id)?;
        let metering_protected = b.usage_metering_protected(now)
            && matches!(
                action,
                ExitCooldownAction::Update | ExitCooldownAction::Delete
            );
        if b.config.lock != LockKind::None || (!b.in_window(now) && !metering_protected) {
            return Ok(());
        }
        let entry = b.rt.exit_cooldowns.get(&action).copied();
        if entry.is_some_and(|cd| cd.is_ready(now)) {
            b.rt.exit_cooldowns.remove(&action);
            self.runtime_dirty = true;
            return Ok(());
        }
        let name = b.config.name.clone();
        let Some(active) = entry.filter(|cd| cd.is_valid(now)) else {
            b.rt.exit_cooldowns
                .insert(action, ExitCooldown::new(now + EXIT_COOLDOWN_SECONDS));
            self.runtime_dirty = true;
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!(
                    "{verb} “{name}” requires a {}-second cooldown. Try again in {}.",
                    EXIT_COOLDOWN_SECONDS as u64,
                    seconds_text(EXIT_COOLDOWN_SECONDS)
                ),
            ));
        };
        let remaining = active.until - now;
        Err(RequestError::new(
            ErrorCode::Cooldown,
            format!(
                "Cooldown active for “{name}”. Try again in {}.",
                seconds_text(remaining)
            ),
        ))
    }

    pub(super) fn cancel_exit(&mut self, id: &str) -> R<()> {
        let b = self.block_mut(id)?;
        b.rt.exit_cooldowns.clear();
        self.runtime_dirty = true;
        Ok(())
    }

    pub(super) fn extend_exit(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let b = self.block_mut(id)?;
        let name = b.config.name.clone();
        let mut cap_reached = false;
        if b.config.lock == LockKind::None && (b.in_window(now) || b.usage_metering_protected(now))
        {
            let mut extended = false;
            for cd in b.rt.exit_cooldowns.values_mut() {
                if cd.can_extend(now) {
                    cd.until = now;
                    cd.extensions += 1;
                    extended = true;
                } else if cd.is_ready(now) {
                    cap_reached = true;
                }
            }
            if extended {
                self.runtime_dirty = true;
                return Ok(());
            }
        }
        if cap_reached {
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!("Exit window for “{name}” can't be extended any further."),
            ));
        }
        if let Some(until) =
            b.rt.exit_cooldowns
                .values()
                .map(|cd| cd.until)
                .filter(|&until| until > now)
                .max_by(|a, b| a.total_cmp(b))
        {
            let remaining = until - now;
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!(
                    "Cooldown active for “{name}”. Try again in {}.",
                    seconds_text(remaining)
                ),
            ));
        }
        let before = b.rt.exit_cooldowns.len();
        b.rt.exit_cooldowns.retain(|_, cd| cd.is_valid(now));
        if b.rt.exit_cooldowns.len() != before {
            self.runtime_dirty = true;
        }
        Err(RequestError::new(
            ErrorCode::Cooldown,
            format!("No ready exit window to extend for “{name}”."),
        ))
    }

    pub(super) fn delete(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            if b.settings_locked_for_window(now, &boot, in_window, in_undo_grace) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is locked and can't be deleted right now",
                        b.config.name
                    ),
                ));
            }
            if let Some(start) =
                self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
            {
                return Err(commitment_locked_error(&b.config, "deleted", start, now));
            }
        }
        self.require_exit_cooldown(id, ExitCooldownAction::Delete, "Deleting", now)?;
        self.close_session(id, now);
        self.p.blocks.retain(|b| b.id != id);
        self.block_counts.remove(id);
        self.compiled_schedules.remove(id);
        self.challenges.remove(id);
        self.p.guesses.remove(id);
        self.random_backoff.remove(id);
        self.challenge_requests.remove(id);
        self.verifying.remove(id);
        self.sent_warnings.retain(|k| k.block_id != id);
        self.sent_usage_warnings.retain(|(bid, _, _)| bid != id);
        self.active_metered_blocks.remove(id);
        self.announced_cooldowns.remove(id);
        self.bump_config_version();
        self.config_dirty = true;
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_start_block(
        &self,
        id: &str,
        minutes: u32,
        pomodoro: Option<PomodoroOverride>,
        now: f64,
        boot: &str,
        zone: &TimeZone,
        mow: f64,
    ) -> R<()> {
        let b = self
            .p
            .blocks
            .iter()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        if b.config.lock == LockKind::Hardcore {
            let start = self.block_window_at(b, now, mow).map_or(now, |w| w.0);
            let end = now + minutes as f64 * 60.0;
            self.check_hardcore_length(&b.config.name, start, end, now)?;
        }
        if self.block_blocks_nothing(b) {
            return Err(format!(
                "“{}” has nothing to block yet. Add a website or an app first.",
                b.config.name
            )
            .into());
        }
        let was_in_window = self.block_window_at(b, now, mow).is_some();
        let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, zone);
        let prev_effective_pomo = b.effective_pomodoro(now);
        if was_in_window
            && b.locked_for_window(now, boot, was_in_window, in_undo_grace)
            && let Some(ov) = pomodoro
            && pomodoro_weakened(prev_effective_pomo, ov)
        {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!(
                    "“{}” is locked and can't add or lengthen breaks while running",
                    b.config.name
                ),
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_start_block(
        &mut self,
        id: &str,
        minutes: u32,
        pomodoro: Option<PomodoroOverride>,
        now: f64,
        boot: &str,
        zone: &TimeZone,
        mow: f64,
    ) -> R<()> {
        let (was_in_window, was_session_active, prev_effective_pomo) = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            (
                self.block_window_at(b, now, mow).is_some(),
                b.session_active(now),
                b.effective_pomodoro(now),
            )
        };
        let compiled = self.compiled_schedules.get(id);
        let b = self
            .p
            .blocks
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        if !was_in_window {
            b.rt.cycle_start = now;
        }
        if !was_session_active {
            b.rt.session_start = now;
        }
        if let Some(ov) = pomodoro {
            if was_in_window && ov != prev_effective_pomo {
                b.rt.cycle_start = now;
            }
            b.rt.pomodoro_override = Some(ov);
        } else if !was_session_active {
            b.rt.pomodoro_override = None;
        }
        b.rt.session_until = b.rt.session_until.max(now + minutes as f64 * 60.0);
        // Clear skip_until before computing undo grace so a re-activated
        // scheduled or usage window cannot inherit a manual grace window.
        b.rt.skip_until = 0.0;
        let non_manual_active = match compiled {
            Some(c) => b.sched_window_at(now, c, mow).is_some(),
            None => b.sched_window_in(now, zone).is_some(),
        } || b.usage_window_in(now, zone).is_some();
        if non_manual_active {
            b.rt.undo_grace_until = 0.0;
        } else if !was_in_window && b.config.lock.is_strict() {
            let mut grace_until = (now + STRICT_UNDO_GRACE).min(b.rt.session_until);
            let next_sched = match compiled {
                Some(c) => b.next_sched_start_at(now, c, mow, zone),
                None => b.next_sched_start_in(now, zone),
            };
            if let Some(next_start) = next_sched {
                grace_until = grace_until.min(next_start);
            }
            b.rt.undo_grace_until = if grace_until > now { grace_until } else { 0.0 };
        }
        b.rt.cooldown_unlock_at = 0.0;
        b.rt.session_unlocked_until = 0.0;
        b.rt.exit_cooldowns.clear();
        b.rt.lock_boot_id = boot.to_string();
        self.announced_cooldowns.remove(id);
        Ok(())
    }

    pub(super) fn start(
        &mut self,
        id: &str,
        minutes: u32,
        pomodoro: Option<PomodoroOverride>,
        now: f64,
    ) -> R<()> {
        if minutes == 0 || minutes > MAX_SESSION_MINUTES {
            return Err("Pick a duration between 1 minute and 30 days".into());
        }
        let pomodoro = pomodoro.map(PomodoroOverride::sanitized);
        let boot = self.boot_id.clone();
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        self.validate_start_block(id, minutes, pomodoro, now, &boot, &zone, mow)?;
        self.apply_start_block(id, minutes, pomodoro, now, &boot, &zone, mow)?;
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn start_blocks(&mut self, ids: &[String], minutes: u32, now: f64) -> R<()> {
        if minutes == 0 || minutes > MAX_SESSION_MINUTES {
            return Err("Pick a duration between 1 minute and 30 days".into());
        }
        let mut unique_ids = Vec::with_capacity(ids.len());
        let mut seen = std::collections::HashSet::with_capacity(ids.len());
        for id in ids {
            if seen.insert(id.as_str()) {
                unique_ids.push(id.as_str());
            }
        }
        if unique_ids.is_empty() {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Pick at least one block to start",
            ));
        }
        let boot = self.boot_id.clone();
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        // Phase 1: validate every block before mutating any runtime state.
        for &id in &unique_ids {
            self.validate_start_block(id, minutes, None, now, &boot, &zone, mow)?;
        }
        // Phase 2: apply the shared start transition to all validated blocks.
        for &id in &unique_ids {
            self.apply_start_block(id, minutes, None, now, &boot, &zone, mow)?;
        }
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn schedule_session(
        &mut self,
        id: &str,
        start_ts: f64,
        end_ts: f64,
        now: f64,
    ) -> R<()> {
        if !start_ts.is_finite() || !end_ts.is_finite() || start_ts <= now {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Choose a start time in the future",
            ));
        }
        if end_ts <= start_ts {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "End time must be after start time",
            ));
        }
        let max_secs = MAX_SESSION_MINUTES as f64 * 60.0;
        let duration = end_ts - start_ts;
        if duration < 60.0 || duration > max_secs {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Pick a duration between 1 minute and 30 days",
            ));
        }
        let b = self
            .p
            .blocks
            .iter()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        if self.block_blocks_nothing(b) {
            return Err(format!(
                "“{}” has nothing to block yet. Add a website or an app first.",
                b.config.name
            )
            .into());
        }
        let mut combined: Vec<[f64; 2]> = b
            .config
            .one_off_sessions
            .iter()
            .copied()
            .filter(|s| s[1] > now)
            .collect();
        combined.push([start_ts, end_ts]);
        let merged = normalize_one_off_sessions(&combined);
        if merged.len() > MAX_ONE_OFF_SESSIONS {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                format!("A block can hold at most {MAX_ONE_OFF_SESSIONS} scheduled sessions"),
            ));
        }
        if let Some(&[m_start, m_end]) = merged.iter().find(|&&[s, e]| s <= start_ts && e >= end_ts)
        {
            if m_end - m_start > max_secs {
                return Err(RequestError::new(
                    ErrorCode::InvalidInput,
                    "Pick a duration between 1 minute and 30 days",
                ));
            }
            if b.config.lock == LockKind::Hardcore {
                let continues_active = m_start <= now + HARDCORE_BREAK
                    || b.hardcore_until(now)
                        .is_some_and(|until| m_start <= until + HARDCORE_BREAK);
                if continues_active {
                    let eff_start = b.window(now).map_or(m_start, |w| w.0.min(m_start));
                    self.check_hardcore_length(&b.config.name, eff_start, m_end, now)?;
                } else if m_end - m_start > MAX_HARDCORE_SECONDS {
                    return Err(format!(
                        "“{}” is hardcore, so a scheduled session can run for at most 7 days in one go.",
                        b.config.name
                    )
                    .into());
                }
            }
        }
        let b = self.block_mut(id)?;
        Arc::make_mut(&mut b.config).one_off_sessions = merged;
        self.bump_config_version();
        self.config_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn cancel_scheduled_session(&mut self, id: &str, start_ts: f64, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        if !start_ts.is_finite() {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Invalid scheduled session timestamp",
            ));
        }
        let boot = self.boot_id.clone();
        let b = self.block_mut(id)?;
        if b.settings_locked(now, &boot) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!("“{}” is locked. Unlock it first.", b.config.name),
            ));
        }
        if b.config
            .one_off_sessions
            .iter()
            .any(|&[s, e]| s <= now && e > now && (s - start_ts).abs() < 1.0)
        {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "That session has already started. Stop the block instead.",
            ));
        }
        let Some(pos) = b
            .config
            .one_off_sessions
            .iter()
            .position(|&[s, _]| s > now && (s - start_ts).abs() < 1.0)
        else {
            return Err(RequestError::new(
                ErrorCode::NotFound,
                "No matching upcoming scheduled session",
            ));
        };
        let removed_start = Arc::make_mut(&mut b.config).one_off_sessions.remove(pos)[0];
        let target_sec = removed_start.round() as i64;
        self.sent_warnings.retain(|k| {
            !(k.block_id == id && k.kind == WarningKind::Schedule && k.target_sec == target_sec)
        });
        self.bump_config_version();
        self.config_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn stop(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        let b = self
            .p
            .blocks
            .iter()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        let in_window = self.block_window_at(b, now, mow).is_some();
        let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
        if b.session_locked_for_window(now, &boot, in_window, in_undo_grace) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!("“{}” is locked. Unlock it first.", b.config.name),
            ));
        }
        self.require_exit_cooldown(id, ExitCooldownAction::Stop, "Stopping", now)?;
        let compiled = self.compiled_schedules.get(id);
        let b = self
            .p
            .blocks
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        if !in_undo_grace {
            let sched = match compiled {
                Some(c) => b.sched_window_at(now, c, mow),
                None => b.sched_window_in(now, &zone),
            };
            if let Some((_, end)) = sched {
                b.rt.skip_until = b.rt.skip_until.max(end.min(now + DAY));
            }
            if let Some((_, end)) = b.usage_window_in(now, &zone) {
                b.rt.skip_until = b.rt.skip_until.max(end.min(now + DAY));
            }
        }
        let mut config_changed = false;
        if b.config
            .one_off_sessions
            .iter()
            .any(|&[s, e]| s <= now && e > now)
        {
            Arc::make_mut(&mut b.config)
                .one_off_sessions
                .retain(|&[s, e]| !(s <= now && e > now));
            config_changed = true;
        }
        b.rt.session_until = 0.0;
        b.rt.session_start = 0.0;
        b.rt.pomodoro_override = None;
        b.rt.undo_grace_until = 0.0;
        b.rt.cooldown_unlock_at = 0.0;
        b.rt.session_unlocked_until = 0.0;
        b.rt.exit_cooldowns.clear();
        b.rt.pause_until = 0.0;
        b.rt.pause_grant = 0.0;
        b.rt.pause_key.clear();
        b.rt.break_cooldown_until = 0.0;
        self.sent_warnings.retain(|k| k.block_id != id);
        self.announced_cooldowns.remove(id);
        if config_changed {
            self.bump_config_version();
            self.config_dirty = true;
        }
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn pause_schedule(&mut self, id: &str, until: f64, now: f64) -> R<()> {
        if !until.is_finite() || until <= now {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Pick a future date and time to pause the schedule until",
            ));
        }
        if until > now + MAX_SCHEDULE_PAUSE_SECONDS {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                format!("Schedules can be paused for at most {MAX_SCHEDULE_PAUSE_DAYS} days"),
            ));
        }
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            if !b.config.schedule_enabled || b.config.schedule.is_empty() {
                return Err(RequestError::new(
                    ErrorCode::InvalidInput,
                    format!("“{}” does not have an active schedule", b.config.name),
                ));
            }
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            if b.settings_locked_for_window(now, &boot, in_window, in_undo_grace)
                || b.session_locked_for_window(now, &boot, in_window, in_undo_grace)
            {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!("“{}” is locked. Unlock it first.", b.config.name),
                ));
            }
            if let Some(start) =
                self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
            {
                return Err(commitment_locked_error(&b.config, "paused", start, now));
            }
        }
        self.require_exit_cooldown(
            id,
            ExitCooldownAction::SchedulePause,
            "Pausing the schedule for",
            now,
        )?;
        let b = self.block_mut(id)?;
        b.rt.schedule_paused_until = until;
        self.sent_warnings
            .retain(|k| !(k.block_id == id && k.kind == WarningKind::Schedule));
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn skip_next_schedule(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let target_end = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            if !b.config.schedule_enabled || b.config.schedule.is_empty() {
                return Err(RequestError::new(
                    ErrorCode::InvalidInput,
                    format!("“{}” does not have an active schedule", b.config.name),
                ));
            }
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            if b.settings_locked_for_window(now, &boot, in_window, in_undo_grace)
                || b.session_locked_for_window(now, &boot, in_window, in_undo_grace)
            {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!("“{}” is locked. Unlock it first.", b.config.name),
                ));
            }
            if let Some(start) =
                self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
            {
                return Err(commitment_locked_error(&b.config, "skipped", start, now));
            }
            let compiled = self.compiled_schedules.get(id);
            let current_sched = match compiled {
                Some(c) => b.sched_window_at(now, c, mow),
                None => b.sched_window_in(now, &zone),
            };
            if let Some((_, end)) = current_sched {
                end
            } else {
                let next_start = match compiled {
                    Some(c) => b.next_weekly_sched_start_at(now, c, mow, &zone),
                    None => b.next_weekly_sched_start_in(now, &zone),
                };
                let Some(start) = next_start else {
                    return Err(RequestError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "“{}” has no upcoming scheduled window to skip",
                            b.config.name
                        ),
                    ));
                };
                // Probe 1 second inside the window (every normalized range is >= 60s)
                // to avoid floating-point boundary rounding at the exact start edge.
                let probe = start + 1.0;
                let window = match compiled {
                    Some(c) => c.window_in(probe, &zone),
                    None => schedule_window_in(&b.config.schedule, probe, &zone),
                };
                let Some((_, end)) = window else {
                    return Err(RequestError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "“{}” has no upcoming scheduled window to skip",
                            b.config.name
                        ),
                    ));
                };
                end
            }
        };
        let target_end = target_end.min(now + MAX_SCHEDULE_PAUSE_SECONDS);
        if !target_end.is_finite() || target_end <= now {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Could not determine the end of the next scheduled window",
            ));
        }
        self.require_exit_cooldown(
            id,
            ExitCooldownAction::SchedulePause,
            "Skipping the schedule for",
            now,
        )?;
        let b = self.block_mut(id)?;
        b.rt.schedule_paused_until = b.rt.schedule_paused_until.max(target_end);
        self.sent_warnings
            .retain(|k| !(k.block_id == id && k.kind == WarningKind::Schedule));
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn resume_schedule(&mut self, id: &str) -> R<()> {
        let b = self.block_mut(id)?;
        b.rt.schedule_paused_until = 0.0;
        b.rt.skip_until = 0.0;
        self.sent_warnings
            .retain(|k| !(k.block_id == id && k.kind == WarningKind::Schedule));
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    fn freeze_guard_window_seconds(&self) -> f64 {
        let max_warning = self
            .p
            .settings
            .warning_minutes
            .iter()
            .copied()
            .filter(|&m| m > 0 && m <= MAX_WARNING_MINUTES)
            .max()
            .unwrap_or(0);
        max_warning.max(MIN_FREEZE_GUARD_MINUTES) as f64 * 60.0
    }

    fn freeze_imminent(&self, now: f64) -> bool {
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        let Some((start, _)) = self.next_scheduled_freeze_window(now, &zone, mow) else {
            return false;
        };
        let remaining = start - now;
        remaining > 0.0 && remaining <= self.freeze_guard_window_seconds()
    }

    fn require_freeze_exit_cooldown(&mut self, action_desc: &str, now: f64) -> R<()> {
        if !self.freeze_imminent(now) {
            return Ok(());
        }
        let until = self.p.freeze_exit_cooldown_until;
        if until > 0.0 && now >= until && now <= until + EXIT_COOLDOWN_GRACE {
            self.p.freeze_exit_cooldown_until = 0.0;
            self.runtime_dirty = true;
            return Ok(());
        }
        if until == 0.0 || now > until + EXIT_COOLDOWN_GRACE {
            self.p.freeze_exit_cooldown_until = now + EXIT_COOLDOWN_SECONDS;
            self.runtime_dirty = true;
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!(
                    "{action_desc} requires a {}-second cooldown. Try again in {}.",
                    EXIT_COOLDOWN_SECONDS as u64,
                    seconds_text(EXIT_COOLDOWN_SECONDS)
                ),
            ));
        }
        let remaining = until - now;
        Err(RequestError::new(
            ErrorCode::Cooldown,
            format!(
                "Freeze schedule cooldown active. Try again in {}.",
                seconds_text(remaining)
            ),
        ))
    }

    pub(super) fn check_settings_change(&mut self, settings: &Settings, now: f64) -> R<()> {
        if !self.caps.freeze
            && (settings.freeze_schedule_enabled
                || settings.freeze_schedule != self.p.settings.freeze_schedule)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Freeze isn't available on {} yet", self.caps.os),
            ));
        }
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let frozen = self.is_frozen(now);
        let reasons = settings_weakening(&self.p.settings, settings);
        if !reasons.is_empty() {
            if let Some(b) = self.p.blocks.iter().find(|b| {
                let in_window = self.block_window_at(b, now, mow).is_some();
                let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
                self.block_settings_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
            }) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is locked, so you can't {} right now.",
                        b.config.name,
                        join_human(&reasons)
                    ),
                ));
            }
            if let Some(b) = self.p.blocks.iter().find(|b| b.in_window(now)) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is currently active, so you can't {} right now.",
                        b.config.name,
                        join_human(&reasons)
                    ),
                ));
            }
            if frozen {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    "Settings can't be relaxed during a freeze",
                ));
            }
        }
        let freeze_reasons = freeze_schedule_weakening(&self.p.settings, settings);
        if !freeze_reasons.is_empty() {
            if let Some(b) = self.p.blocks.iter().find(|b| {
                let in_window = self.block_window_at(b, now, mow).is_some();
                let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
                self.block_settings_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
            }) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is locked, so you can't {} right now.",
                        b.config.name,
                        join_human(&freeze_reasons)
                    ),
                ));
            }
            if let Some(b) = self.p.blocks.iter().find(|b| b.in_window(now)) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is currently active, so you can't {} right now.",
                        b.config.name,
                        join_human(&freeze_reasons)
                    ),
                ));
            }
            if frozen {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!("You can't {} during a freeze.", join_human(&freeze_reasons)),
                ));
            }
            self.require_freeze_exit_cooldown("Weakening the freeze schedule", now)?;
        }
        Ok(())
    }

    pub(super) fn set_settings(&mut self, settings: Settings, now: f64) -> R<()> {
        let settings = validate_settings(settings).map_err(|e| e.0)?;
        self.check_settings_change(&settings, now)?;
        let schedule_changed = settings.freeze_schedule != self.p.settings.freeze_schedule
            || settings.freeze_schedule_enabled != self.p.settings.freeze_schedule_enabled;
        self.p.settings = settings;
        if schedule_changed {
            self.compiled_freeze_schedule = CompiledSchedule::new(&self.p.settings.freeze_schedule);
            self.sent_warnings
                .retain(|k| k.kind != super::warnings::WarningKind::FreezeStarting);
        }
        self.bump_config_version();
        self.config_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn freeze(&mut self, minutes: u32, now: f64) -> R<()> {
        if !self.caps.freeze {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Freeze isn't available on {} yet", self.caps.os),
            ));
        }
        if minutes == 0 || minutes > MAX_FREEZE_MINUTES {
            return Err("Freeze for between 1 minute and 12 hours".into());
        }
        self.p.frozen_until = self.p.frozen_until.max(now + minutes as f64 * 60.0);
        for b in &mut self.p.blocks {
            b.rt.exit_cooldowns.clear();
        }
        self.runtime_dirty = true;
        self.plan_dirty = true;
        self.push_event(
            now,
            "frozen",
            "Frozen".into(),
            "Your computer will stay locked until the timer ends.".into(),
        );
        Ok(())
    }

    pub(super) fn skip_next_freeze(&mut self, now: f64) -> R<f64> {
        if !self.caps.freeze {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Freeze isn't available on {} yet", self.caps.os),
            ));
        }
        if self.is_frozen(now) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "Can't skip a freeze that is already active",
            ));
        }
        if !self.p.settings.freeze_schedule_enabled || self.compiled_freeze_schedule.is_empty() {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "No scheduled freeze is enabled",
            ));
        }
        if self.p.freeze_skip_until > now {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "The next scheduled freeze is already skipped",
            ));
        }
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        if let Some(b) = self.p.blocks.iter().find(|b| {
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            self.block_settings_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
                || b.session_locked_for_window(now, &self.boot_id, in_window, in_undo_grace)
        }) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!(
                    "“{}” is locked, so you can't skip the next freeze right now.",
                    b.config.name
                ),
            ));
        }
        if let Some(b) = self.p.blocks.iter().find(|b| b.in_window(now)) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!(
                    "“{}” is currently active, so you can't skip the next freeze right now.",
                    b.config.name
                ),
            ));
        }
        let Some((_, end)) = self.next_scheduled_freeze_window(now, &zone, mow) else {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "No upcoming scheduled freeze found",
            ));
        };
        self.require_freeze_exit_cooldown("Skipping the next freeze", now)?;
        self.p.freeze_skip_until = end;
        self.sent_warnings
            .retain(|k| k.kind != super::warnings::WarningKind::FreezeStarting);
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(end)
    }
}

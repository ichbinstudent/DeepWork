use std::sync::Arc;

use deepwork_core::format_time;
use deepwork_core::model::{
    AppMode, Block, BlockConfig, CompiledSchedule, ExitCooldownAction, LockKind, WebsiteMode,
    minute_of_week_in, pomodoro_weakened, validate_config_with_lists_at, weakening_reasons_with,
};
use deepwork_core::protocol::ErrorCode;

use super::{Daemon, MAX_BLOCKS, MAX_TOTAL_WEBSITES, R, RequestError, join_human, seconds_text};

pub(super) struct BlockConfigTransition {
    pub(super) runtime_changed: bool,
    pub(super) challenge_invalidated: bool,
    pub(super) left_random_lock: bool,
    pub(super) left_cooldown_lock: bool,
}

fn reset_block_lock_state(b: &mut Block, new: &BlockConfig, boot: String, now: f64) -> bool {
    if new.lock != LockKind::Password {
        b.password_hash.clear();
    }
    let mut runtime_changed = false;
    if new.lock != LockKind::None && !b.rt.exit_cooldowns.is_empty() {
        b.rt.exit_cooldowns.clear();
        runtime_changed = true;
    }
    if new.lock != LockKind::Cooldown && b.rt.has_cooldown_unlock() {
        b.rt.clear_cooldown_unlock();
        runtime_changed = true;
    }
    // (Re)starting or extending a protection ties a restart lock to this boot.
    if new.protect_until > now && new.protect_until != b.config.protect_until {
        b.rt.protect_boot_id = boot;
        runtime_changed = true;
    }
    runtime_changed
}

fn adjust_pomodoro_cycle_start(b: &mut Block, new: &BlockConfig, now: f64) -> bool {
    // Breaks keep the rhythm they had, even if the window now starts
    // earlier. A new rhythm starts now, with focus: picked up halfway, it
    // could land straight in a break.
    let Some((start, _)) = b.window(now) else {
        return false;
    };
    let non_manual_active = b.non_manual_window_active(now);
    let old_effective = b.effective_pomodoro_for_window(now, non_manual_active);
    let new_base = new.pomodoro_config();
    let new_effective = if b.session_active(now)
        && let Some(ov) = b.rt.pomodoro_override
        && (!non_manual_active || !pomodoro_weakened(new_base, ov))
    {
        ov
    } else {
        new_base
    };
    let same = old_effective == new_effective;
    let next_cycle_start = if !same {
        now
    } else if (start..=now).contains(&b.rt.cycle_start) {
        b.rt.cycle_start
    } else {
        start
    };
    if b.rt.cycle_start != next_cycle_start {
        b.rt.cycle_start = next_cycle_start;
        true
    } else {
        false
    }
}

pub(super) fn apply_block_config_transition(
    b: &mut Block,
    new: BlockConfig,
    boot: String,
    now: f64,
) -> BlockConfigTransition {
    let mut runtime_changed = reset_block_lock_state(b, &new, boot, now);
    if adjust_pomodoro_cycle_start(b, &new, now) {
        runtime_changed = true;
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

fn format_commitment_when(start: f64, now: f64) -> String {
    let at = format_time(start);
    let in_text = seconds_text((start - now).max(1.0));
    if at.is_empty() {
        format!("in {in_text}")
    } else {
        format!("at {at} (in {in_text})")
    }
}

fn select_commitment_lock_message<'a>(
    lock: LockKind,
    strict: &'a str,
    restart: &'a str,
    unlockable: &'a str,
) -> &'a str {
    if lock.is_strict() {
        strict
    } else if lock == LockKind::Restart {
        restart
    } else {
        unlockable
    }
}

pub(super) fn commitment_locked_error(
    cfg: &BlockConfig,
    action: &str,
    start: f64,
    now: f64,
) -> RequestError {
    let when = format_commitment_when(start, now);
    let strict_tail = format!(", so it can't be {action}.");
    let tail = select_commitment_lock_message(
        cfg.lock,
        &strict_tail,
        " until you restart your computer.",
        ". Unlock its settings first.",
    );
    RequestError::new(
        ErrorCode::Locked,
        format!("“{}” starts {when} and is committed{tail}", cfg.name),
    )
}

pub(super) fn commitment_weakening_error(
    cfg: &BlockConfig,
    reasons: &[&str],
    start: f64,
    now: f64,
) -> RequestError {
    let when = format_commitment_when(start, now);
    let suffix = select_commitment_lock_message(
        cfg.lock,
        "Wait until the scheduled window ends.",
        "It unlocks after you restart your computer.",
        "Unlock its settings first.",
    );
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
    pub(super) fn check_supported(&self, cfg: &BlockConfig, old: Option<&BlockConfig>) -> R<()> {
        self.check_lock_supported(cfg, old)?;
        self.check_website_allowlist_supported(cfg, old)?;
        self.check_app_allowlist_supported(cfg, old)?;
        self.check_apps_supported(cfg)?;
        self.check_window_titles_supported(cfg, old)?;
        self.check_websites_supported(cfg)?;
        self.check_usage_limit_supported(cfg, old)?;
        Ok(())
    }

    fn check_lock_supported(&self, cfg: &BlockConfig, old: Option<&BlockConfig>) -> R<()> {
        if !self.caps.supports_lock(cfg.lock) && old.map(|o| o.lock) != Some(cfg.lock) {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "The “{}” lock isn't available on {} yet",
                    cfg.lock.label(),
                    self.caps.os
                ),
            ));
        }
        Ok(())
    }

    fn check_website_allowlist_supported(
        &self,
        cfg: &BlockConfig,
        old: Option<&BlockConfig>,
    ) -> R<()> {
        if cfg.website_mode == WebsiteMode::Allow
            && !self.caps.website_allowlist
            && old.map(|o| o.website_mode) != Some(WebsiteMode::Allow)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "Blocking all websites except some isn't available on {} yet",
                    self.caps.os
                ),
            ));
        }
        Ok(())
    }

    fn check_app_allowlist_supported(&self, cfg: &BlockConfig, old: Option<&BlockConfig>) -> R<()> {
        if cfg.app_mode == AppMode::Allow
            && !self.caps.app_allowlist
            && old.map(|o| o.app_mode) != Some(AppMode::Allow)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "Blocking all applications but some isn't available on {} yet",
                    self.caps.os
                ),
            ));
        }
        Ok(())
    }

    fn check_apps_supported(&self, cfg: &BlockConfig) -> R<()> {
        if !cfg.apps.is_empty() && !self.caps.apps {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "Blocking applications isn't available on {} yet",
                    self.caps.os
                ),
            ));
        }
        Ok(())
    }

    fn check_window_titles_supported(&self, cfg: &BlockConfig, old: Option<&BlockConfig>) -> R<()> {
        if cfg.window_titles.is_empty() || self.caps.window_titles {
            return Ok(());
        }
        let adds_new = match old {
            Some(old) => cfg
                .window_titles
                .iter()
                .any(|t| !old.window_titles.iter().any(|o| o.eq_ignore_ascii_case(t))),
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
        Ok(())
    }

    fn check_websites_supported(&self, cfg: &BlockConfig) -> R<()> {
        if (!cfg.websites.is_empty() || !cfg.website_exceptions.is_empty())
            && !self.caps.websites
            && !(cfg.website_mode == WebsiteMode::Allow && self.caps.website_allowlist)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Blocking websites isn't available on {} yet", self.caps.os),
            ));
        }
        Ok(())
    }

    fn check_usage_limit_supported(&self, cfg: &BlockConfig, old: Option<&BlockConfig>) -> R<()> {
        if !cfg.usage_limit_enabled
            || cfg.usage_limit_minutes == 0
            || old.is_some_and(|o| o.usage_limit_enabled)
        {
            return Ok(());
        }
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
        self.check_supported(&config, None)?;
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
        let old_cfg = self
            .p
            .blocks
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.config.as_ref());
        self.check_supported(&new, old_cfg)?;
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

    fn invalidate_block_caches(
        &mut self,
        id: &str,
        transition: &BlockConfigTransition,
        clear_guesses: bool,
        counts: (usize, usize),
        compiled: CompiledSchedule,
    ) -> bool {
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
        let guesses_cleared = clear_guesses && self.p.guesses.remove(id).is_some();
        self.block_counts.insert(id.to_string(), counts);
        self.compiled_schedules.insert(id.to_string(), compiled);
        guesses_cleared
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
        let guesses_cleared =
            self.invalidate_block_caches(id, &transition, clear_guesses, counts, compiled);
        self.bump_config_version();
        self.config_dirty = true;
        if transition.runtime_changed || guesses_cleared {
            self.runtime_dirty = true;
        }
        self.plan_dirty = true;
        Ok(())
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
}

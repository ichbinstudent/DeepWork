use std::sync::Arc;

use deepwork_core::format_time;
use deepwork_core::model::{
    AppMode, Block, BlockConfig, CustomList, ExitCooldownAction, LockKind, WebsiteMode,
    classify_usage_limit_meterability, validate_config_with_lists_at, weakening_reasons_with,
};
use deepwork_core::protocol::ErrorCode;

use super::hardcore::check_hardcore_schedules;
use super::{
    Daemon, MAX_BLOCKS, R, RequestError, join_human, refuse, seconds_text, unlocked_active,
};

/// Changes a block's settings, and what it does right now along with them.
pub(super) fn apply_config(b: &mut Block, new: BlockConfig, boot: &str, now: f64) {
    if new.lock != LockKind::Password {
        b.password_hash.clear();
    }
    if new.lock != LockKind::None {
        b.rt.exit_cooldowns.clear();
    }
    if new.lock != LockKind::Cooldown {
        b.rt.clear_cooldown_unlock();
    }
    // (Re)starting or extending a protection ties a restart lock to this boot.
    if new.protect_until > now && new.protect_until != b.config.protect_until {
        b.rt.protect_boot_id = boot.into();
    }
    // Breaks keep the rhythm they had, even if the window now starts
    // earlier. A new rhythm starts now, with focus: picked up halfway, it
    // could land straight in a break.
    if let Some((start, _)) = b.window(now) {
        let rhythm = b.effective_pomodoro_with(new.pomodoro_config(), now);
        if rhythm != b.effective_pomodoro(now) {
            b.rt.cycle_start = now;
        } else if !(start..=now).contains(&b.rt.cycle_start) {
            b.rt.cycle_start = start;
        }
    }
    b.config = Arc::new(new);
}

pub(super) fn check_protection(cfg: &BlockConfig, now: f64) -> R<()> {
    if cfg.protect_until > now && cfg.lock == LockKind::None {
        return Err("Choose a lock type to protect the settings until a date".into());
    }
    Ok(())
}

fn locked_weakening_error(cfg: &BlockConfig, reasons: &[&str]) -> RequestError {
    let allowed_edits = match (cfg.website_mode, cfg.app_mode) {
        (WebsiteMode::Block, AppMode::Block) => "add websites, apps or schedule time",
        (WebsiteMode::Block, AppMode::Allow) => {
            "add websites or schedule time, or remove allowed apps"
        }
        (WebsiteMode::Allow, AppMode::Block) => {
            "add apps or schedule time, or remove allowed websites"
        }
        (WebsiteMode::Allow, AppMode::Allow) => {
            "add schedule time, or remove allowed websites or apps"
        }
    };
    let (name, reasons) = (&cfg.name, join_human(reasons));
    let message =
        format!("“{name}” is locked, so you can't {reasons}. You can still {allowed_edits}.");
    RequestError {
        code: ErrorCode::Locked,
        message,
    }
}

/// The refusal for a block that starts soon and is protected by its lock
/// already, with the end of the message for a lock that nothing opens, one that
/// a restart opens, and others.
fn committed(cfg: &BlockConfig, start: f64, now: f64, ends: [&str; 3]) -> RequestError {
    let end = match cfg.lock {
        LockKind::Strict | LockKind::Hardcore => ends[0],
        LockKind::Restart => ends[1],
        _ => ends[2],
    };
    let (name, at, wait) = (&cfg.name, format_time(start), seconds_text(start - now));
    let message = format!("“{name}” starts at {at} (in {wait}) and is committed{end}");
    RequestError {
        code: ErrorCode::Locked,
        message,
    }
}

pub(super) fn commitment_weakening_error(
    cfg: &BlockConfig,
    reasons: &[&str],
    start: f64,
    now: f64,
) -> RequestError {
    let ends = [
        "Wait until the scheduled window ends.",
        "It unlocks after you restart your computer.",
        "Unlock its settings first.",
    ];
    let reasons = join_human(reasons);
    let ends = ends.map(|end| format!(", so you can't {reasons}. {end}"));
    committed(cfg, start, now, ends.each_ref().map(String::as_str))
}

impl Daemon {
    pub(super) fn check_not_committed(&self, b: &Block, action: &str, now: f64) -> R<()> {
        let Some(start) = self.commitment(b, now) else {
            return Ok(());
        };
        let strict = format!(", so it can't be {action}.");
        let ends = [
            &strict,
            " until you restart your computer.",
            ". Unlock its settings first.",
        ];
        Err(committed(&b.config, start, now, ends))
    }

    /// Refuse what this OS can't enforce. A block keeps a lock or rules it already
    /// had (e.g. state copied from another machine or switched to Wayland).
    pub(super) fn check_supported(&self, cfg: &BlockConfig, old: Option<&BlockConfig>) -> R<()> {
        let caps = &self.caps;
        let has = |is: &dyn Fn(&BlockConfig) -> bool| is(cfg) && !old.is_some_and(is);
        let only_sites = has(&|c| c.website_mode == WebsiteMode::Allow);
        let only_apps = has(&|c| c.app_mode == AppMode::Allow);
        let sites = cfg.website_rules() > 0
            && !(cfg.website_mode == WebsiteMode::Allow && caps.website_allowlist);
        let title = |t: &String| {
            !old.is_some_and(|o| o.window_titles.iter().any(|o| o.eq_ignore_ascii_case(t)))
        };
        let lock = format!("The “{}” lock", cfg.lock.label());
        let missing = [
            (
                !caps.supports_lock(cfg.lock) && has(&|c| c.lock == cfg.lock),
                &lock[..],
                "yet",
            ),
            (
                !caps.website_allowlist && only_sites,
                "Blocking all websites except some",
                "yet",
            ),
            (
                !caps.app_allowlist && only_apps,
                "Blocking all applications but some",
                "yet",
            ),
            (
                !caps.apps && !cfg.apps.is_empty(),
                "Blocking applications",
                "yet",
            ),
            (
                !caps.window_titles && cfg.window_titles.iter().any(title),
                "Blocking by window title",
                "in this session",
            ),
            (!caps.websites && sites, "Blocking websites", "yet"),
        ];
        if let Some((_, what, end)) = missing.iter().find(|m| m.0) {
            let message = format!("{what} isn't available on {} {end}", caps.os);
            return refuse(ErrorCode::Unsupported, message);
        }
        if has(&|c| c.usage_limit_enabled) && cfg.usage_limit_minutes > 0 {
            let metering = classify_usage_limit_meterability(cfg, &self.p.custom_lists, caps);
            if let Some(reason) = metering.unsupported_reason(&caps.os) {
                return refuse(ErrorCode::Unsupported, reason);
            }
        }
        Ok(())
    }

    pub(super) fn create(
        &mut self,
        config: BlockConfig,
        password_hash: Option<String>,
        now: f64,
    ) -> R<String> {
        let id = Block::new(BlockConfig::default()).id;
        self.create_as(id.clone(), config, password_hash, now)?;
        Ok(id)
    }

    /// With an ID that no block has yet.
    pub(super) fn create_as(
        &mut self,
        id: String,
        config: BlockConfig,
        password_hash: Option<String>,
        now: f64,
    ) -> R<()> {
        if self.p.blocks.len() >= MAX_BLOCKS {
            return Err(format!("There can be at most {MAX_BLOCKS} blocks").into());
        }
        let config = validate_config_with_lists_at(config, &self.p.custom_lists, now)?;
        self.check_total_websites(0, config.website_rules())?;
        check_protection(&config, now)?;
        self.check_supported(&config, None)?;
        let others = self.p.blocks.iter().map(|b| &*b.config);
        check_hardcore_schedules(others.chain([&config]))?;
        let mut b = Block::new(config);
        b.id.clone_from(&id);
        self.check_hardcore_end(&b, None, now)?;
        if b.config.protect_until > now {
            b.rt.protect_boot_id.clone_from(&self.boot_id);
            self.runtime_dirty = true;
        }
        b.password_hash = password_hash.unwrap_or_default();
        if b.config.lock == LockKind::Password && b.password_hash.is_empty() {
            return Err("A password lock needs a password".into());
        }
        self.p.blocks.push(b);
        self.recount(|b| b.id == id);
        self.config_changed();
        Ok(())
    }

    /// Whether new settings make a block weaker that is on, which takes a wait
    /// if it has no lock. Refused if it's locked.
    pub(super) fn check_weakening(
        &self,
        b: &Block,
        new: &BlockConfig,
        new_lists: &[CustomList],
        new_password: bool,
        now: f64,
    ) -> R<bool> {
        let old = &b.config;
        let locked = b.settings_locked(now, &self.boot_id);
        let commitment = self.commitment(b, now);
        let protected = locked || commitment.is_some();
        if !protected && !unlocked_active(b, now) {
            return Ok(false);
        }
        let lists = &self.p.custom_lists;
        let mut reasons = weakening_reasons_with(old, new, lists, new_lists, new_password);
        if protected && new.block_message != old.block_message {
            reasons.push("change the block message");
        }
        if protected && new.redirect_url != old.redirect_url {
            reasons.push("change the redirect URL");
        }
        match commitment {
            _ if reasons.is_empty() => Ok(false),
            _ if locked => Err(locked_weakening_error(old, &reasons)),
            Some(start) => Err(commitment_weakening_error(old, &reasons, start, now)),
            None => Ok(true),
        }
    }

    pub(super) fn update(
        &mut self,
        id: &str,
        config: BlockConfig,
        password_hash: Option<String>,
        now: f64,
    ) -> R<()> {
        self.check_not_frozen(now)?;
        // Websites this adds to a locked block go behind the ones it has,
        // even before the next tick.
        self.order_locked_sites(now);
        let lists = &self.p.custom_lists;
        let new = validate_config_with_lists_at(config, lists, now)?;
        let b = self.find_block(id)?;
        self.check_total_websites(b.config.website_rules(), new.website_rules())?;
        check_protection(&new, now)?;
        self.check_supported(&new, Some(&b.config))?;
        let others = self
            .p
            .blocks
            .iter()
            .filter(|b| b.id != id)
            .map(|b| &*b.config);
        check_hardcore_schedules(others.chain([&new]))?;
        let changed = Block {
            config: Arc::new(new),
            ..b.clone()
        };
        self.check_hardcore_end(&changed, Some(b), now)?;
        let new = &*changed.config;
        let weakens = self.check_weakening(b, new, lists, password_hash.is_some(), now)?;
        let has_password = password_hash.is_some() || !b.password_hash.is_empty();
        if new.lock == LockKind::Password && !has_password {
            return Err("A password lock needs a password".into());
        }
        if weakens {
            self.require_exit_cooldown(id, ExitCooldownAction::Update, "Weakening", now)?;
        }
        let new = Arc::unwrap_or_clone(changed.config);
        self.forget_lock_state(id, &new);
        let boot = self.boot_id.clone();
        let b = self.block_mut(id)?;
        let before = b.rt.clone();
        let new_password = password_hash.is_some();
        if let Some(hash) = password_hash {
            b.password_hash = hash;
        }
        apply_config(b, new, &boot, now);
        self.runtime_dirty |= b.rt != before;
        if new_password {
            self.runtime_dirty |= self.p.guesses.remove(id).is_some();
        }
        self.recount(|b| b.id == id);
        self.config_changed();
        Ok(())
    }

    pub(super) fn delete(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let b = self.find_block(id)?;
        if b.settings_locked(now, &self.boot_id) {
            let message = format!(
                "“{}” is locked and can't be deleted right now",
                b.config.name
            );
            return refuse(ErrorCode::Locked, message);
        }
        self.check_not_committed(b, "deleted", now)?;
        self.require_exit_cooldown(id, ExitCooldownAction::Delete, "Deleting", now)?;
        self.close_session(id, now);
        self.p.blocks.retain(|b| b.id != id);
        self.forget_lock_state(
            id,
            &BlockConfig {
                lock: LockKind::None,
                ..Default::default()
            },
        );
        self.block_counts.remove(id);
        self.verifying.remove(id);
        self.sent_warnings.retain(|k| k.block_id != id);
        self.sent_usage_warnings.retain(|(bid, _, _)| bid != id);
        self.active_metered_blocks.remove(id);
        self.runtime_dirty = true;
        self.config_changed();
        Ok(())
    }

    /// Forgets what belongs to a lock that a block doesn't have with `new`.
    pub(super) fn forget_lock_state(&mut self, id: &str, new: &BlockConfig) {
        if new.lock != LockKind::Random {
            self.random_backoff.remove(id);
            self.challenge_requests.remove(id);
        }
        let length = self.find_block(id).map_or(0, |b| b.config.random_length);
        if new.lock != LockKind::Random || new.random_length != length {
            self.challenges.remove(id);
        }
        if new.lock != LockKind::Cooldown {
            self.announced_cooldowns.remove(id);
        }
        if new.lock != LockKind::Password {
            self.runtime_dirty |= self.p.guesses.remove(id).is_some();
        }
    }
}

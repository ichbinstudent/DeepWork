use std::collections::BTreeSet;
use std::sync::Arc;

use deepwork_core::model::{
    Block, CompiledSchedule, CustomList, EXIT_COOLDOWN_SECONDS, ExitCooldown, ExitCooldownAction,
    LockKind, MAX_CUSTOM_LISTS, Settings, WEEK_MINUTES, custom_list_update_weakens_block,
    new_custom_list_id, schedule_minutes, validate_config_with_lists_at, validate_custom_list,
    validate_settings, weakening_reasons_with,
};
use deepwork_core::protocol::{
    EXPORT_FORMAT_VERSION, ErrorCode, ExportBlock, ExportBundle, ImportMode, ImportReport,
    MAX_IPC_FRAME, MAX_SESSION_NOTE_CHARS, Response, SessionRecord, Stats,
};

use super::blocks::{check_protection, commitment_weakening_error, locked_weakening_error};
use super::sessions::{merge_block_day_stats, prune_sessions_vec};
use super::{
    Daemon, MAX_BLOCKS, MAX_STATS_WEBSITES_PER_DAY, MAX_TOTAL_WEBSITES, R, RequestError,
    seconds_text,
};

#[derive(Default)]
struct ImportStaging {
    blocks: Vec<Block>,
    custom_lists: Vec<CustomList>,
    existing_count: usize,
    weakened_unlocked: Vec<String>,
    invalidated_challenges: Vec<String>,
    left_random_locks: Vec<String>,
    left_cooldown_locks: Vec<String>,
    report: ImportReport,
}

impl Daemon {
    fn export_bundle(&self, include_stats: bool, now: f64) -> ExportBundle {
        ExportBundle {
            format_version: EXPORT_FORMAT_VERSION,
            exported_at: Some(now),
            deepwork_version: Some(deepwork_core::VERSION.into()),
            blocks: self
                .p
                .blocks
                .iter()
                .map(|b| {
                    let mut config = (*b.config).clone();
                    config.one_off_sessions.retain(|s| s[1] > now);
                    ExportBlock {
                        id: Some(b.id.clone()),
                        config,
                        had_password: !b.password_hash.is_empty(),
                    }
                })
                .collect(),
            custom_lists: self.p.custom_lists.clone(),
            settings: self.p.settings.clone(),
            stats: include_stats.then(|| self.p.stats.clone()),
            sessions: include_stats.then(|| self.sessions.clone()),
        }
    }

    pub(super) fn export_config_wire(&self, include_stats: bool, now: f64) -> (bool, Vec<u8>) {
        let bundle = self.export_bundle(include_stats, now);
        let wire = serde_json::to_vec(&Response::typed_ok(bundle)).unwrap_or_default();
        if wire.len() + 1 > MAX_IPC_FRAME {
            let err = Response::refusal(
                ErrorCode::InvalidInput,
                format!(
                    "Export exceeds the {} MiB transfer limit. Try exporting without statistics.",
                    MAX_IPC_FRAME >> 20
                ),
            );
            return (false, serde_json::to_vec(&err).unwrap_or_default());
        }
        (true, wire)
    }

    pub(super) fn import_config(
        &mut self,
        bundle: ExportBundle,
        mode: ImportMode,
        import_stats: bool,
        now: f64,
    ) -> R<ImportReport> {
        self.validate_import_preconditions(&bundle, mode, now)?;
        let settings = validate_settings(bundle.settings).map_err(|e| e.0)?;
        self.check_settings_change(&settings, now)?;

        let custom_lists = match mode {
            ImportMode::Merge => self.p.custom_lists.clone(),
            ImportMode::Replace => Vec::new(),
        };
        let blocks = match mode {
            ImportMode::Merge => self.p.blocks.clone(),
            ImportMode::Replace => Vec::new(),
        };
        let mut staging = ImportStaging {
            existing_count: blocks.len(),
            blocks,
            custom_lists,
            ..Default::default()
        };

        for list in bundle.custom_lists {
            self.stage_import_custom_list(&mut staging, list, mode, now)?;
        }
        for entry in bundle.blocks {
            self.stage_import_block(&mut staging, entry, mode, now)?;
        }
        self.validate_staged_blocks(&staging.blocks, &staging.custom_lists, now)?;
        let staged_stats = if import_stats {
            self.stage_import_stats(bundle.stats, mode, &mut staging.report)?
        } else {
            None
        };
        let staged_sessions = if import_stats {
            self.stage_import_sessions(bundle.sessions, mode, now, &mut staging.report)?
        } else {
            None
        };
        self.enforce_import_exit_cooldowns(&staging.weakened_unlocked, &mut staging.blocks, now)?;

        let mut report = std::mem::take(&mut staging.report);
        self.commit_import(staging, settings, staged_stats, staged_sessions, mode, now);
        report.settings_applied = true;
        Ok(report)
    }

    fn stage_import_custom_list(
        &self,
        staging: &mut ImportStaging,
        list: CustomList,
        mode: ImportMode,
        now: f64,
    ) -> R<()> {
        let mut validated = validate_custom_list(list).map_err(|e| e.0)?;
        let staged_lists = &mut staging.custom_lists;
        let match_idx = if mode == ImportMode::Merge {
            (!validated.id.is_empty())
                .then(|| staged_lists.iter().position(|l| l.id == validated.id))
                .flatten()
                .or_else(|| {
                    staged_lists
                        .iter()
                        .position(|l| l.name.eq_ignore_ascii_case(&validated.name))
                })
        } else if !validated.id.is_empty() {
            staged_lists.iter().position(|l| l.id == validated.id)
        } else {
            None
        };

        if let Some(idx) = match_idx {
            validated.id = staged_lists[idx].id.clone();
            if staged_lists[idx] == validated {
                staging.report.custom_lists_skipped += 1;
                return Ok(());
            }
            self.check_not_frozen(now)?;
            let mut candidate = staged_lists.clone();
            candidate[idx] = validated.clone();
            for b in &self.p.blocks {
                if !b.config.lists.iter().any(|l| l == &validated.id) {
                    continue;
                }
                let settings_locked = b.settings_locked(now, &self.boot_id)
                    || self.commitment_locked(b, now).is_some();
                let unlocked_active = b.config.lock == LockKind::None && b.in_window(now);
                if (settings_locked || unlocked_active)
                    && custom_list_update_weakens_block(&b.config, &self.p.custom_lists, &candidate)
                {
                    if settings_locked {
                        return Err(RequestError::new(
                            ErrorCode::Locked,
                            format!(
                                "“{}” is locked, so you can't remove websites from “{}”.",
                                b.config.name, staged_lists[idx].name
                            ),
                        ));
                    }
                    if unlocked_active && !staging.weakened_unlocked.contains(&b.id) {
                        staging.weakened_unlocked.push(b.id.clone());
                    }
                }
            }
            staged_lists[idx] = validated;
            staging.report.custom_lists_updated += 1;
        } else {
            if validated.id.is_empty() {
                loop {
                    let candidate = new_custom_list_id();
                    if !staged_lists.iter().any(|l| l.id == candidate) {
                        validated.id = candidate;
                        break;
                    }
                }
            }
            staged_lists.push(validated);
            staging.report.custom_lists_added += 1;
        }
        Ok(())
    }

    fn validate_import_preconditions(
        &self,
        bundle: &ExportBundle,
        mode: ImportMode,
        now: f64,
    ) -> R<()> {
        if bundle.format_version > EXPORT_FORMAT_VERSION {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                format!(
                    "This backup was created by a newer version of DeepWork (format {}, this \
                     version reads up to {EXPORT_FORMAT_VERSION}). Update DeepWork before \
                     importing it.",
                    bundle.format_version
                ),
            ));
        }
        if bundle.format_version == 0 {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                format!("Unsupported backup format version 0 (expected {EXPORT_FORMAT_VERSION})."),
            ));
        }
        if mode == ImportMode::Replace {
            if let Some(b) = self.p.blocks.iter().find(|b| self.block_locked(b, now)) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is locked, so you can't replace all blocks right now.",
                        b.config.name
                    ),
                ));
            }
            if let Some(b) = self
                .p
                .blocks
                .iter()
                .find(|b| b.config.lock == LockKind::None && b.in_window(now))
            {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is currently active, so you can't replace all blocks right now. \
                         Stop or delete active blocks first.",
                        b.config.name
                    ),
                ));
            }
            if self.is_frozen(now) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    "Configuration can't be replaced during a freeze.",
                ));
            }
        }
        Ok(())
    }

    fn stage_import_block(
        &self,
        staging: &mut ImportStaging,
        entry: ExportBlock,
        mode: ImportMode,
        now: f64,
    ) -> R<()> {
        let staged_blocks = &mut staging.blocks;
        let match_idx = if mode == ImportMode::Merge {
            entry
                .id
                .as_deref()
                .filter(|id| !id.is_empty())
                .and_then(|id| staged_blocks.iter().position(|b| b.id == id))
                .or_else(|| {
                    staged_blocks
                        .iter()
                        .position(|b| b.config.name.eq_ignore_ascii_case(&entry.config.name))
                })
        } else {
            None
        };

        let mut cfg = entry.config;
        let keep_existing_password = match_idx.is_some_and(|idx| {
            cfg.lock == LockKind::Password && !staged_blocks[idx].password_hash.is_empty()
        });

        if cfg.lock == LockKind::Password && !keep_existing_password {
            cfg.lock = LockKind::None;
            if cfg.protect_until > 0.0 {
                cfg.protect_until = 0.0;
            }
            let display_name = if cfg.name.trim().is_empty() {
                "Unnamed block"
            } else {
                cfg.name.trim()
            };
            staging.report.warnings.push(format!(
                "“{display_name}” used a password lock, which is not included in backups. \
                 It was imported without a lock — set a new password in the block editor."
            ));
        } else if cfg.protect_until > 0.0 && cfg.protect_until <= now {
            cfg.protect_until = 0.0;
        }

        let new_cfg =
            validate_config_with_lists_at(cfg, &staging.custom_lists, now).map_err(|e| e.0)?;
        check_protection(&new_cfg, now)?;

        if let Some(idx) = match_idx {
            let old_lock = staged_blocks[idx].config.lock;
            let old_website_mode = staged_blocks[idx].config.website_mode;
            let old_app_mode = staged_blocks[idx].config.app_mode;
            let old_usage_limit_enabled = staged_blocks[idx].config.usage_limit_enabled;
            let old_window_titles = staged_blocks[idx].config.window_titles.as_slice();
            self.check_supported(
                &new_cfg,
                Some(old_lock),
                Some(old_website_mode),
                Some(old_app_mode),
                Some(old_usage_limit_enabled),
                Some(old_window_titles),
            )?;

            if *staged_blocks[idx].config == new_cfg {
                staging.report.blocks_skipped += 1;
                return Ok(());
            }

            self.check_not_frozen(now)?;

            let base_locked = staged_blocks[idx].settings_locked(now, &self.boot_id);
            let commitment_start = self.commitment_locked(&staged_blocks[idx], now);
            let unlocked_active = idx < staging.existing_count
                && staged_blocks[idx].config.lock == LockKind::None
                && staged_blocks[idx].in_window(now);
            let reasons = if base_locked || commitment_start.is_some() || unlocked_active {
                weakening_reasons_with(
                    &staged_blocks[idx].config,
                    &new_cfg,
                    &self.p.custom_lists,
                    &staging.custom_lists,
                    false,
                )
            } else {
                Vec::new()
            };
            if !reasons.is_empty() {
                if base_locked {
                    return Err(locked_weakening_error(&staged_blocks[idx].config, &reasons));
                }
                if let Some(start) = commitment_start {
                    return Err(commitment_weakening_error(
                        &staged_blocks[idx].config,
                        &reasons,
                        start,
                        now,
                    ));
                }
                if unlocked_active {
                    let id = staged_blocks[idx].id.clone();
                    if !staging.weakened_unlocked.contains(&id) {
                        staging.weakened_unlocked.push(id);
                    }
                }
            }

            let b = &mut staged_blocks[idx];
            if new_cfg.lock != LockKind::Password {
                b.password_hash.clear();
            }
            if new_cfg.lock != LockKind::None {
                b.rt.exit_cooldowns.clear();
            }
            if new_cfg.lock != LockKind::Cooldown {
                b.rt.cooldown_unlock_at = 0.0;
            }
            if new_cfg.protect_until > now && new_cfg.protect_until != b.config.protect_until {
                b.rt.protect_boot_id = self.boot_id.clone();
            }
            if let Some((start, _)) = b.window(now) {
                let same = b.session_active(now) && b.rt.pomodoro_override.is_some()
                    || b.config.pomodoro_config() == new_cfg.pomodoro_config();
                b.rt.cycle_start = if !same {
                    now
                } else if (start..=now).contains(&b.rt.cycle_start) {
                    b.rt.cycle_start
                } else {
                    start
                };
            }
            let challenge_invalidated =
                new_cfg.lock != LockKind::Random || new_cfg.random_length != b.config.random_length;
            let left_random_lock = new_cfg.lock != LockKind::Random;
            let left_cooldown_lock = new_cfg.lock != LockKind::Cooldown;
            let id = b.id.clone();
            b.config = Arc::new(new_cfg);
            if challenge_invalidated {
                staging.invalidated_challenges.push(id.clone());
            }
            if left_random_lock {
                staging.left_random_locks.push(id.clone());
            }
            if left_cooldown_lock {
                staging.left_cooldown_locks.push(id);
            }
            staging.report.blocks_updated += 1;
        } else {
            self.check_supported(&new_cfg, None, None, None, None, None)?;
            let mut b = Block::new(new_cfg);
            if b.config.protect_until > now {
                b.rt.protect_boot_id = self.boot_id.clone();
            }
            staged_blocks.push(b);
            staging.report.blocks_added += 1;
        }
        Ok(())
    }

    fn enforce_import_exit_cooldowns(
        &mut self,
        ids: &[String],
        staged_blocks: &mut [Block],
        now: f64,
    ) -> R<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut first_err: Option<RequestError> = None;
        for id in ids {
            let Some(b) = self.p.blocks.iter_mut().find(|b| b.id == *id) else {
                continue;
            };
            if b.config.lock != LockKind::None || !b.in_window(now) {
                continue;
            }
            let entry =
                b.rt.exit_cooldowns
                    .get(&ExitCooldownAction::Update)
                    .copied();
            if entry.is_some_and(|cd| cd.is_ready(now)) {
                continue;
            }
            let name = b.config.name.clone();
            let err = if let Some(active) = entry.filter(|cd| cd.is_valid(now)) {
                let remaining = active.until - now;
                RequestError::new(
                    ErrorCode::Cooldown,
                    format!(
                        "Cooldown active for “{name}”. Try again in {}.",
                        seconds_text(remaining)
                    ),
                )
            } else {
                b.rt.exit_cooldowns.insert(
                    ExitCooldownAction::Update,
                    ExitCooldown::new(now + EXIT_COOLDOWN_SECONDS),
                );
                self.runtime_dirty = true;
                RequestError::new(
                    ErrorCode::Cooldown,
                    format!(
                        "Weakening “{name}” requires a {}-second cooldown. Try again in {}.",
                        EXIT_COOLDOWN_SECONDS as u64,
                        seconds_text(EXIT_COOLDOWN_SECONDS)
                    ),
                )
            };
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        for id in ids {
            if let Some(b) = staged_blocks.iter_mut().find(|b| b.id == *id) {
                b.rt.exit_cooldowns.remove(&ExitCooldownAction::Update);
            }
        }
        Ok(())
    }

    fn validate_staged_blocks(
        &self,
        staged_blocks: &[Block],
        staged_custom_lists: &[CustomList],
        now: f64,
    ) -> R<()> {
        if staged_custom_lists.len() > MAX_CUSTOM_LISTS {
            return Err(format!(
                "There can be at most {MAX_CUSTOM_LISTS} custom lists (import would result in {})",
                staged_custom_lists.len()
            )
            .into());
        }
        if staged_blocks.len() > MAX_BLOCKS {
            return Err(format!(
                "There can be at most {MAX_BLOCKS} blocks (import would result in {})",
                staged_blocks.len()
            )
            .into());
        }

        let block_websites: usize = staged_blocks
            .iter()
            .map(|b| b.config.websites.len() + b.config.website_exceptions.len())
            .sum();
        let list_websites: usize = staged_custom_lists.iter().map(|l| l.websites.len()).sum();
        let total_websites = block_websites.saturating_add(list_websites);
        if total_websites > MAX_TOTAL_WEBSITES {
            return Err(format!(
                "All blocks and custom lists together can hold at most {MAX_TOTAL_WEBSITES} websites \
                 (import would bring the total to {total_websites})"
            )
            .into());
        }

        // Combined hardcore schedule check across the entire resulting block set.
        let mut hardcore_minutes = BTreeSet::new();
        for b in staged_blocks {
            if b.config.lock == LockKind::Hardcore && b.config.schedule_enabled {
                hardcore_minutes.extend(schedule_minutes(&b.config.schedule));
            }
        }
        if hardcore_minutes.len() >= WEEK_MINUTES as usize {
            return Err(
                "Hardcore schedules must leave some time free every week, so \
                 administrator rights come back now and then (e.g. for updates)"
                    .into(),
            );
        }

        // Hardcore duration check for any resulting hardcore block active right now.
        for b in staged_blocks {
            if b.config.lock == LockKind::Hardcore
                && let Some((start, end)) = b.hardcore_until(now).and_then(|_| b.window(now))
            {
                let prev_end = self
                    .p
                    .blocks
                    .iter()
                    .find(|old| old.id == b.id)
                    .and_then(|old| old.hardcore_until(now))
                    .unwrap_or(0.0);
                if end > prev_end {
                    self.check_hardcore_length(&b.config.name, start, end, now)?;
                }
            }
        }
        Ok(())
    }

    fn stage_import_stats(
        &self,
        imported: Option<Stats>,
        mode: ImportMode,
        report: &mut ImportReport,
    ) -> R<Option<Stats>> {
        let Some(imported) = imported else {
            return Ok(None);
        };
        for (date, day) in &imported {
            if !day.focus_seconds.is_finite() || day.focus_seconds < 0.0 {
                return Err(RequestError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid focus_seconds for stats date “{date}”"),
                ));
            }
            for (bid, bday) in &day.blocks {
                if !bday.focus_seconds.is_finite() || bday.focus_seconds < 0.0 {
                    return Err(RequestError::new(
                        ErrorCode::InvalidInput,
                        format!("Invalid block focus_seconds for “{bid}” on “{date}”"),
                    ));
                }
            }
        }
        let staged = match mode {
            ImportMode::Replace => {
                report.stats_days_merged = imported.len();
                imported
            }
            ImportMode::Merge => {
                let mut merged = self.p.stats.clone();
                for (date, imp) in imported {
                    merged
                        .entry(date)
                        .and_modify(|cur| {
                            cur.focus_seconds = cur.focus_seconds.max(imp.focus_seconds);
                            cur.blocked_apps = cur.blocked_apps.max(imp.blocked_apps);
                            for (app, count) in &imp.apps {
                                let entry = cur.apps.entry(app.clone()).or_default();
                                *entry = (*entry).max(*count);
                            }
                            cur.blocked_websites = cur.blocked_websites.max(imp.blocked_websites);
                            for (site, count) in &imp.websites {
                                if let Some(existing) = cur.websites.get_mut(site) {
                                    *existing = (*existing).max(*count);
                                } else if cur.websites.len() < MAX_STATS_WEBSITES_PER_DAY {
                                    cur.websites.insert(site.clone(), *count);
                                }
                            }
                            for (bid, bimp) in &imp.blocks {
                                let bcur = cur.blocks.entry(bid.clone()).or_default();
                                merge_block_day_stats(bcur, bimp, MAX_STATS_WEBSITES_PER_DAY);
                            }
                        })
                        .or_insert(imp);
                    report.stats_days_merged += 1;
                }
                merged
            }
        };
        Ok(Some(staged))
    }

    fn stage_import_sessions(
        &self,
        imported: Option<Vec<SessionRecord>>,
        mode: ImportMode,
        now: f64,
        report: &mut ImportReport,
    ) -> R<Option<Vec<SessionRecord>>> {
        let Some(imported) = imported else {
            return Ok(None);
        };
        let mut sanitized = Vec::with_capacity(imported.len());
        for mut rec in imported {
            if rec.id.trim().is_empty()
                || !rec.start_ts.is_finite()
                || rec.start_ts < 0.0
                || !rec.focus_seconds.is_finite()
                || rec.focus_seconds < 0.0
                || rec.end_ts.is_some_and(|e| !e.is_finite() || e < 0.0)
            {
                return Err(RequestError::new(
                    ErrorCode::InvalidInput,
                    "Backup contains an invalid session history record.",
                ));
            }
            if rec.note.chars().count() > MAX_SESSION_NOTE_CHARS {
                rec.note = rec.note.chars().take(MAX_SESSION_NOTE_CHARS).collect();
            }
            sanitized.push(rec);
        }
        let mut staged = match mode {
            ImportMode::Replace => {
                report.sessions_merged = sanitized.len();
                sanitized
            }
            ImportMode::Merge => {
                let mut merged = self.sessions.clone();
                for rec in sanitized {
                    if let Some(existing) = merged.iter_mut().find(|s| s.id == rec.id) {
                        existing.focus_seconds = existing.focus_seconds.max(rec.focus_seconds);
                        existing.blocked_count = existing.blocked_count.max(rec.blocked_count);
                        if existing.end_ts.is_none() {
                            existing.end_ts = rec.end_ts;
                        }
                        if existing.note.is_empty() && !rec.note.is_empty() {
                            existing.note = rec.note;
                        }
                    } else {
                        merged.push(rec);
                    }
                    report.sessions_merged += 1;
                }
                merged
            }
        };
        prune_sessions_vec(&mut staged, now);
        Ok(Some(staged))
    }

    fn commit_import(
        &mut self,
        staging: ImportStaging,
        settings: Settings,
        staged_stats: Option<Stats>,
        staged_sessions: Option<Vec<SessionRecord>>,
        mode: ImportMode,
        now: f64,
    ) {
        // All validations succeeded — commit atomically.
        self.order_locked_sites(now);
        self.p.custom_lists = staging.custom_lists;
        self.p.blocks = staging.blocks;
        self.p.settings = settings;
        if let Some(stats) = staged_stats {
            self.p.stats = stats;
        }
        if let Some(sessions) = staged_sessions {
            self.sessions = sessions;
            self.sessions_dirty = true;
        }
        self.block_counts = self
            .p
            .blocks
            .iter()
            .map(|b| {
                (
                    b.id.clone(),
                    (
                        b.config.effective_websites_with(&self.p.custom_lists).len(),
                        b.config.effective_apps().len(),
                    ),
                )
            })
            .collect();
        self.compiled_schedules = self
            .p
            .blocks
            .iter()
            .map(|b| (b.id.clone(), CompiledSchedule::new(&b.config.schedule)))
            .collect();
        self.compiled_freeze_schedule = CompiledSchedule::new(&self.p.settings.freeze_schedule);
        self.sent_warnings
            .retain(|k| k.kind != super::warnings::WarningKind::FreezeStarting);
        if mode == ImportMode::Replace {
            self.challenges.clear();
            self.random_backoff.clear();
            self.challenge_requests.clear();
            self.announced_cooldowns.clear();
            self.p.guesses.clear();
            self.verifying.clear();
        } else {
            for id in &staging.invalidated_challenges {
                self.challenges.remove(id);
            }
            for id in &staging.left_random_locks {
                self.random_backoff.remove(id);
                self.challenge_requests.remove(id);
            }
            for id in &staging.left_cooldown_locks {
                self.announced_cooldowns.remove(id);
            }
            self.p.guesses.retain(|id, _| {
                self.p
                    .blocks
                    .iter()
                    .any(|b| b.id == *id && b.config.lock == LockKind::Password)
            });
        }
        self.order_locked_sites(now);
        self.bump_config_version();
        self.plan_dirty = true;
        self.config_dirty = true;
        self.runtime_dirty = true;
    }
}

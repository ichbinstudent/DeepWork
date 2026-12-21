use std::collections::BTreeSet;
use std::sync::Arc;

use deepwork_core::model::{
    Block, CompiledSchedule, CustomList, LockKind, MAX_CUSTOM_LISTS, Settings, WEEK_MINUTES,
    custom_list_update_weakens_block, new_custom_list_id, schedule_minutes,
    validate_config_with_lists_at, validate_custom_list, validate_settings, weakening_reasons_with,
};
use deepwork_core::protocol::{
    EXPORT_FORMAT_VERSION, ErrorCode, ExportBlock, ExportBundle, ImportMode, ImportReport,
    MAX_IPC_FRAME, Response, Stats,
};

use super::blocks::{check_protection, locked_weakening_error};
use super::{Daemon, MAX_BLOCKS, MAX_TOTAL_WEBSITES, R, RequestError};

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

        let mut staged_custom_lists: Vec<CustomList> = match mode {
            ImportMode::Merge => self.p.custom_lists.clone(),
            ImportMode::Replace => Vec::new(),
        };
        let mut staged_blocks: Vec<Block> = match mode {
            ImportMode::Merge => self.p.blocks.clone(),
            ImportMode::Replace => Vec::new(),
        };
        let mut report = ImportReport::default();

        for list in bundle.custom_lists {
            self.stage_import_custom_list(&mut staged_custom_lists, list, mode, now, &mut report)?;
        }
        for entry in bundle.blocks {
            self.stage_import_block(
                &mut staged_blocks,
                &staged_custom_lists,
                entry,
                mode,
                now,
                &mut report,
            )?;
        }
        self.validate_staged_blocks(&staged_blocks, &staged_custom_lists, now)?;
        let staged_stats = if import_stats {
            self.stage_import_stats(bundle.stats, mode, &mut report)?
        } else {
            None
        };

        self.commit_import(
            staged_blocks,
            staged_custom_lists,
            settings,
            staged_stats,
            mode,
            now,
        );
        report.settings_applied = true;
        Ok(report)
    }

    fn stage_import_custom_list(
        &self,
        staged_lists: &mut Vec<CustomList>,
        list: CustomList,
        mode: ImportMode,
        now: f64,
        report: &mut ImportReport,
    ) -> R<()> {
        let mut validated = validate_custom_list(list).map_err(|e| e.0)?;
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
                report.custom_lists_skipped += 1;
                return Ok(());
            }
            let mut candidate = staged_lists.clone();
            candidate[idx] = validated.clone();
            for b in &self.p.blocks {
                if b.config.lists.iter().any(|l| l == &validated.id)
                    && b.settings_locked(now, &self.boot_id)
                    && custom_list_update_weakens_block(&b.config, &self.p.custom_lists, &candidate)
                {
                    return Err(RequestError::new(
                        ErrorCode::Locked,
                        format!(
                            "“{}” is locked, so you can't remove websites from “{}”.",
                            b.config.name, staged_lists[idx].name
                        ),
                    ));
                }
            }
            staged_lists[idx] = validated;
            report.custom_lists_updated += 1;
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
            report.custom_lists_added += 1;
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
            if let Some(b) = self.p.blocks.iter().find(|b| b.locked(now, &self.boot_id)) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is locked, so you can't replace all blocks right now.",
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
        staged_blocks: &mut Vec<Block>,
        staged_custom_lists: &[CustomList],
        entry: ExportBlock,
        mode: ImportMode,
        now: f64,
        report: &mut ImportReport,
    ) -> R<()> {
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
            report.warnings.push(format!(
                "“{display_name}” used a password lock, which is not included in backups. \
                 It was imported without a lock — set a new password in the block editor."
            ));
        } else if cfg.protect_until > 0.0 && cfg.protect_until <= now {
            cfg.protect_until = 0.0;
        }

        let new_cfg =
            validate_config_with_lists_at(cfg, staged_custom_lists, now).map_err(|e| e.0)?;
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
                report.blocks_skipped += 1;
                return Ok(());
            }

            if staged_blocks[idx].settings_locked(now, &self.boot_id) {
                let reasons = weakening_reasons_with(
                    &staged_blocks[idx].config,
                    &new_cfg,
                    &self.p.custom_lists,
                    staged_custom_lists,
                    false,
                );
                if !reasons.is_empty() {
                    return Err(locked_weakening_error(&staged_blocks[idx].config, &reasons));
                }
            }

            let b = &mut staged_blocks[idx];
            if new_cfg.lock != LockKind::Password {
                b.password_hash.clear();
            }
            if new_cfg.protect_until > now && new_cfg.protect_until != b.config.protect_until {
                b.rt.protect_boot_id = self.boot_id.clone();
            }
            if let Some((start, _)) = b.window(now) {
                let same = (b.config.break_every, b.config.break_length)
                    == (new_cfg.break_every, new_cfg.break_length);
                b.rt.cycle_start = if !same {
                    now
                } else if (start..=now).contains(&b.rt.cycle_start) {
                    b.rt.cycle_start
                } else {
                    start
                };
            }
            b.config = Arc::new(new_cfg);
            report.blocks_updated += 1;
        } else {
            self.check_supported(&new_cfg, None, None, None, None, None)?;
            let mut b = Block::new(new_cfg);
            if b.config.protect_until > now {
                b.rt.protect_boot_id = self.boot_id.clone();
            }
            staged_blocks.push(b);
            report.blocks_added += 1;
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
                                let entry = cur.websites.entry(site.clone()).or_default();
                                *entry = (*entry).max(*count);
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

    fn commit_import(
        &mut self,
        staged_blocks: Vec<Block>,
        staged_custom_lists: Vec<CustomList>,
        settings: Settings,
        staged_stats: Option<Stats>,
        mode: ImportMode,
        now: f64,
    ) {
        // All validations succeeded — commit atomically.
        self.order_locked_sites(now);
        self.p.custom_lists = staged_custom_lists;
        self.p.blocks = staged_blocks;
        self.p.settings = settings;
        if let Some(stats) = staged_stats {
            self.p.stats = stats;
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
        if !self.p.settings.freeze_schedule_enabled || self.p.settings.freeze_schedule.is_empty() {
            self.p.freeze_skip_until = 0.0;
        }
        if mode == ImportMode::Replace {
            self.challenges.clear();
            self.p.guesses.clear();
            self.verifying.clear();
        } else {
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

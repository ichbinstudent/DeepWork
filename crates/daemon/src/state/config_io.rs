use deepwork_core::model::{
    Block, BlockConfig, CustomList, ExitCooldownAction, LockKind, MAX_CUSTOM_LISTS, Settings,
    is_valid_date_key, validate_config_with_lists_at, validate_custom_list, validate_settings,
};
use deepwork_core::protocol::{
    EXPORT_FORMAT_VERSION, ErrorCode, ExportBlock, ExportBundle, ImportMode, ImportReport,
    MAX_IPC_FRAME, MAX_SESSION_NOTE_CHARS, SessionRecord, Stats,
};

use super::blocks::{apply_config, check_protection};
use super::custom_lists::{check_total, ensure_id, total_websites};
use super::hardcore::check_hardcore_schedules;
use super::requests::encode;
use super::sessions::{merge_day_stats, prune_sessions};
use super::{
    Daemon, MAX_BLOCKS, MAX_STATS_WEBSITES_PER_DAY, R, encode_ok_wire, refuse, unlocked_active,
};

const MAX_IMPORT_ID_LEN: usize = 128;

/// Validate an imported session or block identifier.
///
/// Matches daemon-generated IDs (`next_session_id`, `Block::new`), UUIDs,
/// slugs, and `FREEZE_SESSION_BLOCK_ID` while rejecting empty strings,
/// whitespace, control characters, and formula-prefixed values (such as
/// leading `=`, `+`, `-`, `@`).
pub(super) fn is_valid_import_id(id: &str) -> bool {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    id.len() <= MAX_IMPORT_ID_LEN
        && id.starts_with(is_word)
        && id.chars().all(|c| is_word(c) || c == '-')
}

fn is_valid_amount(n: f64) -> bool {
    n.is_finite() && n >= 0.0
}

/// What an import makes of the blocks and custom lists, until all of it proves
/// to be valid and allowed.
struct Staging {
    blocks: Vec<Block>,
    custom_lists: Vec<CustomList>,
    /// Blocks without a lock that are on and would block less.
    weakened: Vec<String>,
    report: ImportReport,
}

/// Which of the items (given by ID and name) an imported one with this ID, or
/// else with this name, stands for.
fn find_same<'a>(
    mut items: impl Iterator<Item = (&'a str, &'a str)> + Clone,
    id: &str,
    name: &str,
) -> Option<usize> {
    let by_id = items
        .clone()
        .position(|item| !id.is_empty() && item.0 == id);
    by_id.or_else(|| items.position(|item| item.1.eq_ignore_ascii_case(name)))
}

fn imported_config(
    mut cfg: BlockConfig,
    has_password: bool,
    custom_lists: &[CustomList],
    warnings: &mut Vec<String>,
    now: f64,
) -> R<BlockConfig> {
    if cfg.lock == LockKind::Password && !has_password {
        cfg.lock = LockKind::None;
        cfg.protect_until = 0.0;
        let name = match cfg.name.trim() {
            "" => "Unnamed block",
            name => name,
        };
        warnings.push(format!(
            "“{name}” used a password lock, which is not included in backups. \
             It was imported without a lock — set a new password in the block editor."
        ));
    } else if (0.0..=now).contains(&cfg.protect_until) {
        cfg.protect_until = 0.0;
    }
    let cfg = validate_config_with_lists_at(cfg, custom_lists, now)?;
    check_protection(&cfg, now)?;
    Ok(cfg)
}

fn check_stats(stats: &Stats) -> R<()> {
    for (date, day) in stats {
        if !is_valid_date_key(date) {
            return Err(format!("Invalid stats date key “{date}” (expected YYYY-MM-DD)").into());
        }
        if !is_valid_amount(day.focus_seconds) {
            return Err(format!("Invalid focus_seconds for stats date “{date}”").into());
        }
        for (id, block) in &day.blocks {
            if !is_valid_import_id(id) {
                return Err(format!("Invalid block ID “{id}” in stats for “{date}”").into());
            }
            if !is_valid_amount(block.focus_seconds) {
                let message = format!("Invalid block focus_seconds for “{id}” on “{date}”");
                return Err(message.into());
            }
        }
    }
    Ok(())
}

fn merge_sessions(sessions: &mut Vec<SessionRecord>, imported: Vec<SessionRecord>) -> R<()> {
    for mut rec in imported {
        if !is_valid_import_id(&rec.id)
            || !is_valid_import_id(&rec.block_id)
            || !is_valid_amount(rec.start_ts)
            || !is_valid_amount(rec.focus_seconds)
            || !rec.end_ts.is_none_or(is_valid_amount)
        {
            return Err("Backup contains an invalid session history record.".into());
        }
        if let Some((end, _)) = rec.note.char_indices().nth(MAX_SESSION_NOTE_CHARS) {
            rec.note.truncate(end);
        }
        let Some(existing) = sessions.iter_mut().find(|s| s.id == rec.id) else {
            sessions.push(rec);
            continue;
        };
        existing.focus_seconds = existing.focus_seconds.max(rec.focus_seconds);
        existing.blocked_count = existing.blocked_count.max(rec.blocked_count);
        existing.end_ts = existing.end_ts.or(rec.end_ts);
        if existing.note.is_empty() {
            existing.note = rec.note;
        }
    }
    Ok(())
}

impl Daemon {
    fn export_bundle(&self, include_stats: bool, now: f64) -> ExportBundle {
        let blocks = self.p.blocks.iter().map(|b| {
            let mut config = BlockConfig::clone(&b.config);
            config.one_off_sessions.retain(|s| s[1] > now);
            let id = Some(b.id.clone());
            ExportBlock {
                id,
                config,
                had_password: !b.password_hash.is_empty(),
            }
        });
        ExportBundle {
            format_version: EXPORT_FORMAT_VERSION,
            exported_at: Some(now),
            deepwork_version: Some(deepwork_core::VERSION.into()),
            blocks: blocks.collect(),
            custom_lists: self.p.custom_lists.clone(),
            settings: self.p.settings.clone(),
            stats: include_stats.then(|| self.p.stats.clone()),
            sessions: include_stats.then(|| self.sessions.clone()),
        }
    }

    pub(super) fn export_config_wire(&self, include_stats: bool, now: f64) -> Vec<u8> {
        let wire = encode_ok_wire(self.export_bundle(include_stats, now));
        if wire.len() <= MAX_IPC_FRAME {
            return wire;
        }
        let max = MAX_IPC_FRAME >> 20;
        encode::<()>(Err(format!(
            "Export exceeds the {max} MiB transfer limit. Try exporting without statistics."
        )
        .into()))
    }

    pub(super) fn import_config(
        &mut self,
        bundle: ExportBundle,
        mode: ImportMode,
        import_stats: bool,
        now: f64,
    ) -> R<ImportReport> {
        let merge = mode == ImportMode::Merge;
        self.check_import(&bundle, merge, now)?;
        let settings = validate_settings(bundle.settings)?;
        self.check_settings_change(&settings, now)?;

        let mut staging = Staging {
            blocks: if merge {
                self.p.blocks.clone()
            } else {
                Vec::new()
            },
            custom_lists: if merge {
                self.p.custom_lists.clone()
            } else {
                Vec::new()
            },
            weakened: Vec::new(),
            report: ImportReport::default(),
        };
        for list in bundle.custom_lists {
            self.stage_custom_list(&mut staging, list, merge, now)?;
        }
        for entry in bundle.blocks {
            self.stage_block(&mut staging, entry, merge, now)?;
        }
        self.check_staged(&staging, now)?;

        let mut stats = None;
        if let Some(imported) = bundle.stats.filter(|_| import_stats) {
            check_stats(&imported)?;
            staging.report.stats_days_merged = imported.len();
            let stats = stats.insert(if merge {
                self.p.stats.clone()
            } else {
                Stats::new()
            });
            for (date, new) in imported {
                stats
                    .entry(date)
                    .and_modify(|cur| merge_day_stats(cur, &new, MAX_STATS_WEBSITES_PER_DAY))
                    .or_insert(new);
            }
        }
        let mut sessions = None;
        if let Some(imported) = bundle.sessions.filter(|_| import_stats) {
            staging.report.sessions_merged = imported.len();
            let sessions = sessions.insert(if merge {
                self.sessions.clone()
            } else {
                Vec::new()
            });
            merge_sessions(sessions, imported)?;
            prune_sessions(sessions, now);
        }

        self.require_exit_cooldowns(&staging.weakened, now)?;
        for b in staging
            .blocks
            .iter_mut()
            .filter(|b| staging.weakened.contains(&b.id))
        {
            b.rt.exit_cooldowns.remove(&ExitCooldownAction::Update);
        }
        staging.report.settings_applied = true;
        let report = std::mem::take(&mut staging.report);
        self.commit_import(staging, settings, merge, now);
        self.p.stats = stats.unwrap_or_else(|| std::mem::take(&mut self.p.stats));
        if let Some(sessions) = sessions {
            self.sessions = sessions;
            self.sessions_dirty = true;
        }
        Ok(report)
    }

    fn check_import(&self, bundle: &ExportBundle, merge: bool, now: f64) -> R<()> {
        const MAX: u32 = EXPORT_FORMAT_VERSION;
        let version = bundle.format_version;
        if version > MAX {
            return Err(format!(
                "This backup was created by a newer version of DeepWork (format {version}, this \
                 version reads up to {MAX}). Update DeepWork before importing it."
            )
            .into());
        }
        if version == 0 {
            let message = format!("Unsupported backup format version 0 (expected {MAX}).");
            return Err(message.into());
        }
        if merge {
            return Ok(());
        }
        let mut blocks = self.p.blocks.iter();
        let name = |b: &Block| b.config.name.clone();
        let message = if let Some(b) = blocks.clone().find(|b| self.block_locked(b, now)) {
            format!(
                "“{}” is locked, so you can't replace all blocks right now.",
                name(b)
            )
        } else if let Some(b) = blocks.find(|b| unlocked_active(b, now)) {
            format!(
                "“{}” is currently active, so you can't replace all blocks right now. \
                 Stop or delete active blocks first.",
                name(b)
            )
        } else if self.is_frozen(now) {
            "Configuration can't be replaced during a freeze.".into()
        } else {
            return Ok(());
        };
        refuse(ErrorCode::Locked, message)
    }

    fn stage_custom_list(
        &self,
        staging: &mut Staging,
        list: CustomList,
        merge: bool,
        now: f64,
    ) -> R<()> {
        let mut list = validate_custom_list(list)?;
        let lists = &mut staging.custom_lists;
        let names = lists.iter().map(|l| (&l.id[..], &l.name[..]));
        let Some(idx) =
            find_same(names, &list.id, &list.name).filter(|&idx| merge || lists[idx].id == list.id)
        else {
            ensure_id(&mut list, lists);
            lists.push(list);
            staging.report.custom_lists_added += 1;
            return Ok(());
        };
        let id = lists[idx].id.clone();
        list.id.clone_from(&id);
        if lists[idx] == list {
            staging.report.custom_lists_skipped += 1;
            return Ok(());
        }
        self.check_not_frozen(now)?;
        let old = std::mem::replace(&mut lists[idx], list).name;
        let refusal = |block: &str| {
            format!("“{block}” is locked, so you can't remove websites from “{old}”.")
        };
        staging
            .weakened
            .extend(self.weakened_by_list(&id, lists, refusal, now)?);
        staging.report.custom_lists_updated += 1;
        Ok(())
    }

    fn stage_block(
        &self,
        staging: &mut Staging,
        entry: ExportBlock,
        merge: bool,
        now: f64,
    ) -> R<()> {
        let names = staging
            .blocks
            .iter()
            .map(|b| (&b.id[..], &b.config.name[..]));
        let id = entry.id.unwrap_or_default();
        let same = find_same(names, &id, &entry.config.name).filter(|_| merge);
        let has_password = same.is_some_and(|idx| !staging.blocks[idx].password_hash.is_empty());
        let report = &mut staging.report;
        let (lists, warnings) = (&staging.custom_lists, &mut report.warnings);
        let new = imported_config(entry.config, has_password, lists, warnings, now)?;
        let Some(idx) = same else {
            self.check_supported(&new, None)?;
            let mut b = Block::new(new);
            if b.config.protect_until > now {
                b.rt.protect_boot_id.clone_from(&self.boot_id);
            }
            staging.blocks.push(b);
            report.blocks_added += 1;
            return Ok(());
        };
        let b = &mut staging.blocks[idx];
        self.check_supported(&new, Some(&b.config))?;
        if *b.config == new {
            report.blocks_skipped += 1;
            return Ok(());
        }
        self.check_not_frozen(now)?;
        // One that this import has just added isn't on yet.
        if self.check_weakening(b, &new, lists, false, now)? && self.find_block(&b.id).is_ok() {
            staging.weakened.push(b.id.clone());
        }
        apply_config(b, new, &self.boot_id, now);
        report.blocks_updated += 1;
        Ok(())
    }

    fn check_staged(&self, staging: &Staging, now: f64) -> R<()> {
        let (blocks, lists) = (&staging.blocks, &staging.custom_lists);
        for (count, max, what) in [
            (lists.len(), MAX_CUSTOM_LISTS, "custom lists"),
            (blocks.len(), MAX_BLOCKS, "blocks"),
        ] {
            if count > max {
                let message =
                    format!("There can be at most {max} {what} (import would result in {count})");
                return Err(message.into());
            }
        }
        check_total(total_websites(blocks, lists), "import")?;
        check_hardcore_schedules(blocks.iter().map(|b| &*b.config))?;
        blocks.iter().try_for_each(|b| {
            let old = self.p.blocks.iter().find(|old| old.id == b.id);
            self.check_hardcore_end(b, old, now)
        })
    }

    fn commit_import(&mut self, staging: Staging, settings: Settings, merge: bool, now: f64) {
        self.order_locked_sites(now);
        for b in &staging.blocks {
            self.forget_lock_state(&b.id, &b.config);
        }
        if !merge {
            self.challenges.clear();
            self.random_backoff.clear();
            self.challenge_requests.clear();
            self.announced_cooldowns.clear();
            self.p.guesses.clear();
            self.verifying.clear();
            self.block_counts.clear();
        }
        self.p.custom_lists = staging.custom_lists;
        self.p.blocks = staging.blocks;
        self.p.settings = settings;
        self.recount(|_| true);
        self.forget_freeze_warnings();
        self.order_locked_sites(now);
        self.config_changed();
        self.runtime_dirty = true;
    }
}

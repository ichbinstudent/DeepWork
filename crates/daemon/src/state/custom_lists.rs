use std::collections::BTreeSet;
use std::sync::Arc;

use deepwork_core::model::{
    CustomList, ExitCooldownAction, LockKind, MAX_CUSTOM_LISTS, MAX_WEBSITES,
    custom_list_update_weakens_block, minute_of_week_in, new_custom_list_id, validate_custom_list,
};
use deepwork_core::protocol::ErrorCode;

use super::{Daemon, MAX_TOTAL_WEBSITES, R, RequestError};

impl Daemon {
    pub(super) fn check_total_websites_for_custom_list(
        &self,
        id: Option<&str>,
        new_count: usize,
    ) -> R<()> {
        if let Some(id) = id {
            let Some(old) = self.p.custom_lists.iter().find(|l| l.id == id) else {
                return Ok(());
            };
            if new_count <= old.websites.len() {
                return Ok(());
            }
        } else if new_count == 0 {
            return Ok(());
        }
        let other_blocks: usize = self
            .p
            .blocks
            .iter()
            .map(|b| b.config.websites.len() + b.config.website_exceptions.len())
            .sum();
        let other_lists: usize = self
            .p
            .custom_lists
            .iter()
            .filter(|l| Some(l.id.as_str()) != id)
            .map(|l| l.websites.len())
            .sum();
        let total = other_blocks
            .saturating_add(other_lists)
            .saturating_add(new_count);
        if total > MAX_TOTAL_WEBSITES {
            return Err(format!(
                "All blocks and custom lists together can hold at most {MAX_TOTAL_WEBSITES} \
                 websites (this would bring the total to {total})"
            )
            .into());
        }
        Ok(())
    }

    pub(super) fn create_custom_list(&mut self, list: CustomList) -> R<String> {
        if self.p.custom_lists.len() >= MAX_CUSTOM_LISTS {
            return Err(format!("There can be at most {MAX_CUSTOM_LISTS} custom lists").into());
        }
        let mut validated = validate_custom_list(list).map_err(|e| e.0)?;
        if validated.id.is_empty() {
            loop {
                let candidate = new_custom_list_id();
                if !self.p.custom_lists.iter().any(|l| l.id == candidate) {
                    validated.id = candidate;
                    break;
                }
            }
        } else if self.p.custom_lists.iter().any(|l| l.id == validated.id) {
            return Err(format!("Custom list ID “{}” already exists", validated.id).into());
        }
        self.check_total_websites_for_custom_list(None, validated.websites.len())?;
        let id = validated.id.clone();
        self.p.custom_lists.push(validated);
        self.bump_config_version();
        self.config_dirty = true;
        Ok(id)
    }

    pub(super) fn update_custom_list(
        &mut self,
        id: &str,
        list: CustomList,
        merge_only: bool,
        now: f64,
    ) -> R<()> {
        self.check_not_frozen(now)?;
        let Some(idx) = self.p.custom_lists.iter().position(|l| l.id == id) else {
            return Err(RequestError::new(
                ErrorCode::NotFound,
                format!("Custom list “{id}” not found"),
            ));
        };
        let mut incoming = list;
        incoming.id = id.to_string();
        let mut validated = validate_custom_list(incoming).map_err(|e| e.0)?;

        if merge_only {
            let mut merged = self.p.custom_lists[idx].websites.clone();
            let mut seen: BTreeSet<String> = merged.iter().cloned().collect();
            for site in validated.websites {
                if seen.insert(site.clone()) {
                    merged.push(site);
                }
            }
            if merged.len() > MAX_WEBSITES {
                return Err(format!(
                    "A custom list can hold at most {MAX_WEBSITES} websites (merging would result in {})",
                    merged.len()
                )
                .into());
            }
            validated.websites = merged;
        }

        self.check_total_websites_for_custom_list(Some(id), validated.websites.len())?;

        // Check lock-weakening rules for every locked block that references this list,
        // and collect active or usage-metering unlocked blocks weakened by the change.
        let mut candidate_lists = self.p.custom_lists.clone();
        candidate_lists[idx] = validated.clone();
        let existing_name = self.p.custom_lists[idx].name.clone();
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let mut weakened_unlocked = Vec::new();
        for b in &self.p.blocks {
            if !b.config.lists.iter().any(|l| l == id) {
                continue;
            }
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            let settings_locked =
                self.block_settings_locked_at(b, now, mow, &zone, in_window, in_undo_grace);
            let unlocked_active = b.config.lock == LockKind::None
                && (in_window || b.usage_metering_protected_in(now, &zone));
            if !(settings_locked || unlocked_active) {
                continue;
            }
            if !custom_list_update_weakens_block(&b.config, &self.p.custom_lists, &candidate_lists)
            {
                continue;
            }
            if settings_locked {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is locked, so you can't remove websites from “{existing_name}”. \
                         You can still add websites or use additive merge.",
                        b.config.name
                    ),
                ));
            }
            if unlocked_active {
                weakened_unlocked.push(b.id.clone());
            }
        }
        if !weakened_unlocked.is_empty() {
            self.arm_or_check_update_exit_cooldowns(&weakened_unlocked, now)?;
            for block_id in &weakened_unlocked {
                if let Some(b) = self.p.blocks.iter_mut().find(|b| b.id == *block_id)
                    && b.rt
                        .exit_cooldowns
                        .remove(&ExitCooldownAction::Update)
                        .is_some()
                {
                    self.runtime_dirty = true;
                }
            }
        }

        // Preserve lock priority order before adding newly introduced domains.
        self.order_locked_sites(now);
        self.p.custom_lists[idx] = validated;
        self.refresh_block_counts_for_list(id);
        self.bump_config_version();
        self.config_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn delete_custom_list(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let Some(idx) = self.p.custom_lists.iter().position(|l| l.id == id) else {
            return Err(RequestError::new(
                ErrorCode::NotFound,
                format!("Custom list “{id}” not found"),
            ));
        };
        let list_name = self.p.custom_lists[idx].name.clone();
        let mut candidate_lists = self.p.custom_lists.clone();
        candidate_lists.remove(idx);
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let mut weakened_unlocked = Vec::new();
        for b in &self.p.blocks {
            if !b.config.lists.iter().any(|l| l == id) {
                continue;
            }
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            if self.block_settings_locked_at(b, now, mow, &zone, in_window, in_undo_grace) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is locked, so you can't delete “{list_name}”.",
                        b.config.name
                    ),
                ));
            }
            let unlocked_active = b.config.lock == LockKind::None
                && (in_window || b.usage_metering_protected_in(now, &zone));
            if unlocked_active
                && custom_list_update_weakens_block(
                    &b.config,
                    &self.p.custom_lists,
                    &candidate_lists,
                )
            {
                weakened_unlocked.push(b.id.clone());
            }
        }
        if !weakened_unlocked.is_empty() {
            self.arm_or_check_update_exit_cooldowns(&weakened_unlocked, now)?;
            for block_id in &weakened_unlocked {
                if let Some(b) = self.p.blocks.iter_mut().find(|b| b.id == *block_id)
                    && b.rt
                        .exit_cooldowns
                        .remove(&ExitCooldownAction::Update)
                        .is_some()
                {
                    self.runtime_dirty = true;
                }
            }
        }

        self.p.custom_lists.remove(idx);
        let mut affected_ids = Vec::new();
        for b in &mut self.p.blocks {
            if b.config.lists.iter().any(|l| l == id) {
                let mut cfg = (*b.config).clone();
                cfg.lists.retain(|l| l != id);
                b.config = Arc::new(cfg);
                affected_ids.push(b.id.clone());
            }
        }
        for block_id in affected_ids {
            if let Some(b) = self.p.blocks.iter().find(|b| b.id == block_id) {
                let counts = (
                    b.config.effective_websites_with(&self.p.custom_lists).len(),
                    b.config.effective_apps().len(),
                );
                self.block_counts.insert(block_id, counts);
            }
        }
        self.bump_config_version();
        self.config_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    fn refresh_block_counts_for_list(&mut self, list_id: &str) {
        let updates: Vec<(String, (usize, usize))> = self
            .p
            .blocks
            .iter()
            .filter(|b| b.config.lists.iter().any(|l| l == list_id))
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
        for (block_id, counts) in updates {
            self.block_counts.insert(block_id, counts);
        }
    }
}

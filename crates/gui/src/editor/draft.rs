//! Unsaved block edits and the editor's local rules for existing locks.

use std::collections::HashSet;

use deepwork_core::model::{
    AppMode, BlockConfig, MAX_WEBSITES, normalize_app_rule, normalize_domain,
};

pub(super) struct BlockDraft {
    pub(super) original: BlockConfig,
    pub(super) config: BlockConfig,
    pub(super) locked: bool,
    other_apps: Vec<String>,
}

impl BlockDraft {
    pub(super) fn new(config: BlockConfig, locked: bool) -> Self {
        Self {
            original: config.clone(),
            config,
            locked,
            other_apps: Vec::new(),
        }
    }

    pub(super) fn removable_site(&self, site: &str) -> bool {
        !self.locked || !self.original.websites.iter().any(|w| w == site)
    }

    pub(super) fn remove_site(&mut self, site: &str) {
        if self.removable_site(site) {
            self.config.websites.retain(|w| w != site);
        }
    }

    pub(super) fn clear_sites(&mut self) {
        if !self.locked {
            self.config.websites.clear();
        }
    }

    pub(super) fn add_sites(&mut self, input: &str) -> Result<(), String> {
        let domains = input
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|s| !s.is_empty())
            .map(|site| normalize_domain(site).map_err(|e| e.0))
            .collect::<Result<Vec<_>, _>>()?;
        for site in domains {
            if !self.config.websites.contains(&site) {
                self.config.websites.push(site);
            }
        }
        Ok(())
    }

    pub(super) fn import_sites(&mut self, domains: Vec<String>) -> (usize, usize) {
        let mut have: HashSet<_> = self.config.websites.iter().cloned().collect();
        let room = MAX_WEBSITES.saturating_sub(self.config.websites.len());
        let new: Vec<_> = domains
            .into_iter()
            .filter(|d| have.insert(d.clone()))
            .collect();
        let added = new.len().min(room);
        let dropped = new.len() - added;
        self.config.websites.extend(new.into_iter().take(added));
        (added, dropped)
    }

    pub(super) fn removable_app(&self, rule: &str) -> bool {
        !self.locked
            || self.original.app_mode == AppMode::Allow
            || !self
                .original
                .apps
                .iter()
                .any(|a| a.eq_ignore_ascii_case(rule))
    }

    pub(super) fn remove_app(&mut self, rule: &str) {
        if self.removable_app(rule) {
            self.config.apps.retain(|a| a != rule);
        }
    }

    pub(super) fn can_add_apps(&self) -> bool {
        !self.locked || self.original.app_mode == AppMode::Block
    }

    pub(super) fn add_apps(&mut self, rules: &[String]) -> Result<(), String> {
        if !self.can_add_apps() {
            return Err("You can't add allowed apps while this block is locked.".into());
        }
        let normalized = rules
            .iter()
            .map(|rule| normalize_app_rule(rule, self.config.app_mode).map_err(|e| e.0))
            .collect::<Result<Vec<_>, _>>()?;
        for rule in normalized {
            if !self
                .config
                .apps
                .iter()
                .any(|a| a.eq_ignore_ascii_case(&rule))
            {
                self.config.apps.push(rule);
            }
        }
        Ok(())
    }

    pub(super) fn set_app_mode(&mut self, mode: AppMode) -> bool {
        if self.locked || self.config.app_mode == mode {
            return false;
        }
        self.config.app_mode = mode;
        std::mem::swap(&mut self.config.apps, &mut self.other_apps);
        true
    }
}

#[cfg(test)]
mod tests;

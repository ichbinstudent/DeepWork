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
    site_set: HashSet<String>,
    original_site_set: HashSet<String>,
}

impl BlockDraft {
    pub(super) fn new(config: BlockConfig, locked: bool) -> Self {
        let site_set: HashSet<String> = config.websites.iter().cloned().collect();
        let original_site_set = if locked {
            site_set.clone()
        } else {
            HashSet::new()
        };
        Self {
            original: config.clone(),
            config,
            locked,
            other_apps: Vec::new(),
            site_set,
            original_site_set,
        }
    }

    pub(super) fn removable_site(&self, site: &str) -> bool {
        !self.locked || !self.original_site_set.contains(site)
    }

    pub(super) fn remove_site(&mut self, site: &str) {
        if self.removable_site(site) && self.site_set.remove(site) {
            self.config.websites.retain(|w| w != site);
        }
    }

    pub(super) fn clear_sites(&mut self) {
        if !self.locked {
            self.config.websites.clear();
            self.site_set.clear();
        }
    }

    pub(super) fn add_sites(&mut self, input: &str) -> Result<(), String> {
        let domains = input
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|s| !s.is_empty())
            .map(|site| normalize_domain(site).map_err(|e| e.0))
            .collect::<Result<Vec<_>, _>>()?;
        for site in domains {
            if self.site_set.insert(site.clone()) {
                self.config.websites.push(site);
            }
        }
        Ok(())
    }

    pub(super) fn import_sites(&mut self, domains: Vec<String>) -> (usize, usize) {
        let mut room = MAX_WEBSITES.saturating_sub(self.config.websites.len());
        let mut added = 0;
        let mut dropped = 0;
        let mut overflow_seen = HashSet::new();
        for domain in domains {
            if self.site_set.contains(&domain) {
                continue;
            }
            if room > 0 {
                self.site_set.insert(domain.clone());
                self.config.websites.push(domain);
                room -= 1;
                added += 1;
            } else if overflow_seen.insert(domain) {
                dropped += 1;
            }
        }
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

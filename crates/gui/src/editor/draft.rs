//! Unsaved block edits and the editor's local rules for existing locks.

use std::collections::{HashMap, HashSet};

use deepwork_core::lists;
use deepwork_core::model::{
    AppMode, BlockConfig, MAX_URL_PATTERNS, MAX_WEBSITES, MAX_WINDOW_TITLES, WebsiteMode,
    is_path_or_wildcard_rule, normalize_app_rule, normalize_schedule, normalize_url_pattern_rule,
    normalize_website_rule, normalize_window_title, split_schedule_ranges,
    website_rule_has_wildcard, website_rule_host,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RangeLockState {
    Unlocked,
    PartiallyLocked,
    Locked,
}

/// Split normalized weekly minute ranges into per-day `(day, start_min, end_min)` entries.
pub(super) fn per_day_schedule_ranges(ranges: &[[u32; 2]]) -> Vec<(usize, u32, u32)> {
    let mut out = Vec::new();
    for r in normalize_schedule(ranges) {
        let mut a = r[0];
        while a < r[1] {
            let day = (a / 1440) as usize;
            let day_start = day as u32 * 1440;
            let end = r[1].min(day_start + 1440);
            out.push((day, a - day_start, end - day_start));
            a = end;
        }
    }
    out
}

/// Subtract `remove` from `ranges` and return the normalized result.
pub(super) fn subtract_range(ranges: &[[u32; 2]], remove: [u32; 2]) -> Vec<[u32; 2]> {
    let mut out = Vec::new();
    for r in normalize_schedule(ranges) {
        if r[1] <= remove[0] || r[0] >= remove[1] {
            out.push(r);
        } else {
            if r[0] < remove[0] {
                out.push([r[0], remove[0]]);
            }
            if r[1] > remove[1] {
                out.push([remove[1], r[1]]);
            }
        }
    }
    normalize_schedule(&out)
}

fn for_each_host_suffix(host: &str, mut f: impl FnMut(&str)) {
    let mut suffix = host;
    loop {
        f(suffix);
        match suffix.find('.') {
            Some(i) => suffix = &suffix[i + 1..],
            None => break,
        }
    }
}

fn record_path_exception(
    exception_path_count: &mut usize,
    path_exception_hosts: &mut HashMap<String, usize>,
    exc: &str,
) {
    if !is_path_or_wildcard_rule(exc) {
        return;
    }
    *exception_path_count += 1;
    for_each_host_suffix(website_rule_host(exc), |suffix| {
        if let Some(count) = path_exception_hosts.get_mut(suffix) {
            *count += 1;
        } else {
            path_exception_hosts.insert(suffix.to_string(), 1);
        }
    });
}

fn import_unique_domains(
    target: &mut Vec<String>,
    set: &mut HashSet<String>,
    domains: Vec<String>,
    mut on_insert: impl FnMut(&str),
) -> (usize, usize) {
    let mut room = MAX_WEBSITES.saturating_sub(target.len());
    if set.is_empty() {
        let total = domains.len();
        let to_add = total.min(room);
        let dropped = total - to_add;
        set.reserve(to_add);
        target.reserve(to_add);
        for domain in domains.into_iter().take(to_add) {
            if set.insert(domain.clone()) {
                on_insert(&domain);
            }
            target.push(domain);
        }
        return (to_add, dropped);
    }
    let mut added = 0;
    let mut dropped = 0;
    let to_reserve = room.min(domains.len());
    set.reserve(to_reserve);
    target.reserve(to_reserve);
    for domain in domains {
        if set.contains(&domain) {
            continue;
        }
        if room > 0 {
            on_insert(&domain);
            set.insert(domain.clone());
            target.push(domain);
            room -= 1;
            added += 1;
        } else {
            dropped += 1;
        }
    }
    (added, dropped)
}

pub(super) struct BlockDraft {
    pub(super) original: BlockConfig,
    pub(super) config: BlockConfig,
    pub(super) locked: bool,
    other_sites: Vec<String>,
    other_apps: Vec<String>,
    other_pending_site: String,
    other_pending_app: String,
    site_set: HashSet<String>,
    original_site_set: HashSet<String>,
    exception_set: HashSet<String>,
    site_path_count: usize,
    other_site_path_count: usize,
    exception_path_count: usize,
    path_exception_hosts: HashMap<String, usize>,
}

impl BlockDraft {
    #[cfg(test)]
    pub(super) fn new(config: BlockConfig, locked: bool) -> Self {
        Self::from_baseline(config.clone(), config, locked)
    }

    pub(super) fn from_baseline(original: BlockConfig, config: BlockConfig, locked: bool) -> Self {
        let site_set: HashSet<String> = config.websites.iter().cloned().collect();
        let original_site_set = if locked {
            original.websites.iter().cloned().collect()
        } else {
            HashSet::new()
        };
        let exception_set: HashSet<String> = config.website_exceptions.iter().cloned().collect();
        let site_path_count = site_set
            .iter()
            .filter(|site| is_path_or_wildcard_rule(site))
            .count();
        let mut exception_path_count = 0usize;
        let mut path_exception_hosts = HashMap::new();
        for exc in &exception_set {
            record_path_exception(&mut exception_path_count, &mut path_exception_hosts, exc);
        }
        Self {
            original,
            config,
            locked,
            other_sites: Vec::new(),
            other_apps: Vec::new(),
            other_pending_site: String::new(),
            other_pending_app: String::new(),
            site_set,
            original_site_set,
            exception_set,
            site_path_count,
            other_site_path_count: 0,
            exception_path_count,
            path_exception_hosts,
        }
    }

    fn index_path_exception(&mut self, exc: &str) {
        record_path_exception(
            &mut self.exception_path_count,
            &mut self.path_exception_hosts,
            exc,
        );
    }

    fn unindex_path_exception(&mut self, exc: &str) {
        if !is_path_or_wildcard_rule(exc) {
            return;
        }
        self.exception_path_count = self.exception_path_count.saturating_sub(1);
        for_each_host_suffix(website_rule_host(exc), |suffix| {
            if let Some(count) = self.path_exception_hosts.get_mut(suffix) {
                *count -= 1;
                if *count == 0 {
                    self.path_exception_hosts.remove(suffix);
                }
            }
        });
    }

    pub(super) fn is_config_dirty(&self) -> bool {
        self.config != self.original
    }

    pub(super) fn is_dirty(
        &self,
        pending_site: &str,
        pending_exception: &str,
        pending_app: &str,
        pending_window_title: &str,
        pending_password: &str,
    ) -> bool {
        self.is_config_dirty()
            || !pending_site.trim().is_empty()
            || !pending_exception.trim().is_empty()
            || !pending_app.trim().is_empty()
            || !pending_window_title.trim().is_empty()
            || !pending_password.is_empty()
    }

    pub(super) fn has_removable_schedule_ranges(&self) -> bool {
        let current = normalize_schedule(&self.config.schedule);
        if current.is_empty() {
            return false;
        }
        if self.schedule_locked() {
            current != normalize_schedule(&self.original.schedule)
        } else {
            true
        }
    }

    pub(super) fn schedule_locked(&self) -> bool {
        self.locked && self.original.schedule_enabled
    }

    pub(super) fn set_schedule(&mut self, mut ranges: Vec<[u32; 2]>) -> Vec<[u32; 2]> {
        if self.schedule_locked() {
            ranges.extend(self.original.schedule.iter().copied());
        }
        let normalized = normalize_schedule(&ranges);
        self.config.schedule = normalized.clone();
        normalized
    }

    pub(super) fn add_schedule_ranges(
        &mut self,
        days: &[usize],
        start_min: u32,
        end_min: u32,
    ) -> Result<Vec<[u32; 2]>, String> {
        let added = split_schedule_ranges(days, start_min, end_min)?;
        let mut merged = self.config.schedule.clone();
        merged.extend(added);
        Ok(self.set_schedule(merged))
    }

    pub(super) fn remove_schedule_range(&mut self, range: [u32; 2]) -> Vec<[u32; 2]> {
        let reduced = subtract_range(&self.config.schedule, range);
        self.set_schedule(reduced)
    }

    pub(super) fn range_lock_state(&self, range: [u32; 2]) -> RangeLockState {
        if !self.schedule_locked() || range[1] <= range[0] {
            return RangeLockState::Unlocked;
        }
        let fixed = normalize_schedule(&self.original.schedule);
        let mut covered = 0u32;
        for f in &fixed {
            let lo = range[0].max(f[0]);
            let hi = range[1].min(f[1]);
            if hi > lo {
                covered += hi - lo;
            }
        }
        let len = range[1] - range[0];
        if covered == 0 {
            RangeLockState::Unlocked
        } else if covered >= len {
            RangeLockState::Locked
        } else {
            RangeLockState::PartiallyLocked
        }
    }

    pub(super) fn removable_site(&self, site: &str) -> bool {
        !self.locked
            || self.original.website_mode == WebsiteMode::Allow
            || !self.original_site_set.contains(site)
    }

    pub(super) fn remove_site(&mut self, site: &str) {
        if self.removable_site(site) && self.site_set.remove(site) {
            if is_path_or_wildcard_rule(site) {
                self.site_path_count = self.site_path_count.saturating_sub(1);
            }
            self.config.websites.retain(|w| w != site);
        }
    }

    pub(super) fn clear_sites(&mut self) {
        if !self.locked || self.original.website_mode == WebsiteMode::Allow {
            self.config.websites.clear();
            self.site_set.clear();
            self.site_path_count = 0;
        }
    }

    pub(super) fn can_add_sites(&self) -> bool {
        !self.locked || self.original.website_mode == WebsiteMode::Block
    }

    pub(super) fn add_sites(&mut self, input: &str) -> Result<(), String> {
        if !self.can_add_sites() {
            return Err("You can't add allowed websites while this block is locked.".into());
        }
        let rules = input
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|s| !s.is_empty())
            .map(|site| normalize_website_rule(site).map_err(|e| e.0))
            .collect::<Result<Vec<_>, _>>()?;
        for site in rules {
            if self.site_set.insert(site.clone()) {
                if is_path_or_wildcard_rule(&site) {
                    self.site_path_count += 1;
                }
                self.config.websites.push(site);
            }
        }
        Ok(())
    }

    /// Returns a human-readable explanation if `site` will be enforced via
    /// browser policies only (rather than system-wide `/etc/hosts` and SNI
    /// filtering).
    pub(super) fn browser_scoped_site_reason(&self, site: &str) -> Option<&'static str> {
        if is_path_or_wildcard_rule(site) {
            return Some(if website_rule_has_wildcard(site) {
                "Wildcard URL rule — enforced in supported browsers only"
            } else {
                "URL path rule — enforced in supported browsers only"
            });
        }
        if self.config.website_mode == WebsiteMode::Block
            && self.path_exception_hosts.contains_key(site)
        {
            return Some("Has a path exception — enforced in supported browsers only");
        }
        None
    }

    /// Whether this block contains any URL path/wildcard website rule or path
    /// exception that relies on browser-only policy enforcement.
    pub(super) fn has_browser_scoped_rules(&self) -> bool {
        self.site_path_count > 0
            || (self.config.website_mode == WebsiteMode::Block && self.exception_path_count > 0)
    }

    #[cfg(test)]
    pub(super) fn import_sites(&mut self, domains: Vec<String>) -> (usize, usize) {
        if !self.can_add_sites() {
            return (0, 0);
        }
        let mut room = MAX_WEBSITES.saturating_sub(self.config.websites.len());
        let mut added = 0;
        let mut dropped = 0;
        let mut overflow_seen = HashSet::new();
        for domain in domains {
            if self.site_set.contains(&domain) {
                continue;
            }
            if room > 0 {
                if is_path_or_wildcard_rule(&domain) {
                    self.site_path_count += 1;
                }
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

    /// Import pre-deduplicated normalized domains (such as the output of
    /// `lists::parse_domain_list`) without allocating an overflow `HashSet`
    /// on the GTK main thread.
    pub(super) fn import_unique_sites(&mut self, domains: Vec<String>) -> (usize, usize) {
        if !self.can_add_sites() {
            return (0, 0);
        }
        let site_path_count = &mut self.site_path_count;
        import_unique_domains(
            &mut self.config.websites,
            &mut self.site_set,
            domains,
            |domain| {
                if is_path_or_wildcard_rule(domain) {
                    *site_path_count += 1;
                }
            },
        )
    }

    pub(super) fn set_website_mode(
        &mut self,
        mode: WebsiteMode,
        pending_site: &mut String,
    ) -> bool {
        if self.locked || self.config.website_mode == mode {
            return false;
        }
        self.config.website_mode = mode;
        std::mem::swap(&mut self.config.websites, &mut self.other_sites);
        std::mem::swap(&mut self.site_path_count, &mut self.other_site_path_count);
        std::mem::swap(pending_site, &mut self.other_pending_site);
        self.site_set = self.config.websites.iter().cloned().collect();
        true
    }

    pub(super) fn should_show_exceptions(&self) -> bool {
        self.config.website_mode == WebsiteMode::Block
            && (!self.config.website_exceptions.is_empty()
                || self.config.lists.iter().any(|id| {
                    deepwork_core::model::is_custom_list_id(id)
                        || lists::get(id).is_some_and(|list| !list.websites.is_empty())
                }))
    }

    pub(super) fn can_add_exceptions(&self) -> bool {
        !self.locked
    }

    pub(super) fn removable_exception(&self, _site: &str) -> bool {
        true
    }

    pub(super) fn add_exceptions(&mut self, input: &str) -> Result<(), String> {
        if !self.can_add_exceptions() {
            return Err("You can't add website exceptions while this block is locked.".into());
        }
        let rules = input
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|s| !s.is_empty())
            .map(|site| normalize_website_rule(site).map_err(|e| e.0))
            .collect::<Result<Vec<_>, _>>()?;
        let new_count = rules
            .iter()
            .filter(|s| !self.exception_set.contains(*s))
            .count();
        if self.config.website_exceptions.len() + new_count > MAX_WEBSITES {
            return Err(format!(
                "A block can hold at most {MAX_WEBSITES} website exceptions"
            ));
        }
        for site in rules {
            if self.exception_set.insert(site.clone()) {
                self.index_path_exception(&site);
                self.config.website_exceptions.push(site);
            }
        }
        Ok(())
    }

    /// Import pre-deduplicated normalized exception domains while enforcing
    /// lock rules and [`MAX_WEBSITES`].
    pub(super) fn import_unique_exceptions(&mut self, domains: Vec<String>) -> (usize, usize) {
        if !self.can_add_exceptions() {
            return (0, 0);
        }
        let exception_path_count = &mut self.exception_path_count;
        let path_exception_hosts = &mut self.path_exception_hosts;
        import_unique_domains(
            &mut self.config.website_exceptions,
            &mut self.exception_set,
            domains,
            |domain| {
                record_path_exception(exception_path_count, path_exception_hosts, domain);
            },
        )
    }

    pub(super) fn remove_exception(&mut self, site: &str) {
        if self.removable_exception(site) && self.exception_set.remove(site) {
            self.unindex_path_exception(site);
            self.config.website_exceptions.retain(|w| w != site);
        }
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

    pub(super) fn remove_apps(&mut self, rules: &[String]) -> Vec<String> {
        let locked_block = self.locked && self.original.app_mode == AppMode::Block;
        let original_apps = &self.original.apps;
        let mut removed = Vec::new();
        self.config.apps.retain(|a| {
            if !rules.iter().any(|r| a.eq_ignore_ascii_case(r)) {
                return true;
            }
            if locked_block && original_apps.iter().any(|o| o.eq_ignore_ascii_case(a)) {
                return true;
            }
            removed.push(a.clone());
            false
        });
        removed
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

    pub(super) fn set_app_mode(&mut self, mode: AppMode, pending_app: &mut String) -> bool {
        if self.locked || self.config.app_mode == mode {
            return false;
        }
        self.config.app_mode = mode;
        std::mem::swap(&mut self.config.apps, &mut self.other_apps);
        std::mem::swap(pending_app, &mut self.other_pending_app);
        true
    }

    pub(super) fn removable_window_title(&self, pattern: &str) -> bool {
        !self.locked
            || !self
                .original
                .window_titles
                .iter()
                .any(|p| p.eq_ignore_ascii_case(pattern))
    }

    pub(super) fn remove_window_title(&mut self, pattern: &str) {
        if self.removable_window_title(pattern) {
            self.config.window_titles.retain(|p| p != pattern);
        }
    }

    pub(super) fn add_window_title(&mut self, raw: &str) -> Result<(), String> {
        let pattern = normalize_window_title(raw).map_err(|e| e.0)?;
        if self
            .config
            .window_titles
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&pattern))
        {
            return Ok(());
        }
        if self.config.window_titles.len() >= MAX_WINDOW_TITLES {
            return Err(format!(
                "A block can hold at most {MAX_WINDOW_TITLES} window-title rules"
            ));
        }
        self.config.window_titles.push(pattern);
        Ok(())
    }

    pub(super) fn removable_url_pattern(&self, pattern: &str) -> bool {
        !self.locked || !self.original.url_patterns.iter().any(|p| p == pattern)
    }

    pub(super) fn remove_url_pattern(&mut self, pattern: &str) {
        if self.removable_url_pattern(pattern) {
            self.config.url_patterns.retain(|p| p != pattern);
        }
    }

    pub(super) fn add_url_pattern(&mut self, raw: &str) -> Result<(), String> {
        let pattern = normalize_url_pattern_rule(raw).map_err(|e| e.0)?;
        if self.config.url_patterns.iter().any(|p| p == &pattern) {
            return Ok(());
        }
        if self.config.url_patterns.len() >= MAX_URL_PATTERNS {
            return Err(format!(
                "A block can hold at most {MAX_URL_PATTERNS} URL pattern rules"
            ));
        }
        self.config.url_patterns.push(pattern);
        Ok(())
    }

    pub(super) fn import_unique_url_patterns(&mut self, patterns: Vec<String>) -> (usize, usize) {
        let mut added = 0;
        let mut dropped = 0;
        for pattern in patterns {
            if self.config.url_patterns.iter().any(|p| p == &pattern) {
                continue;
            }
            if self.config.url_patterns.len() < MAX_URL_PATTERNS {
                self.config.url_patterns.push(pattern);
                added += 1;
            } else {
                dropped += 1;
            }
        }
        (added, dropped)
    }

    pub(super) fn can_add_url_pattern_exceptions(&self) -> bool {
        !self.locked
    }

    pub(super) fn removable_url_pattern_exception(&self, _pattern: &str) -> bool {
        true
    }

    pub(super) fn remove_url_pattern_exception(&mut self, pattern: &str) {
        if self.removable_url_pattern_exception(pattern) {
            self.config.url_pattern_exceptions.retain(|p| p != pattern);
        }
    }

    pub(super) fn add_url_pattern_exception(&mut self, raw: &str) -> Result<(), String> {
        if !self.can_add_url_pattern_exceptions() {
            return Err("You can't add URL pattern exceptions while this block is locked.".into());
        }
        let pattern = normalize_url_pattern_rule(raw).map_err(|e| e.0)?;
        if self
            .config
            .url_pattern_exceptions
            .iter()
            .any(|p| p == &pattern)
        {
            return Ok(());
        }
        if self.config.url_pattern_exceptions.len() >= MAX_URL_PATTERNS {
            return Err(format!(
                "A block can hold at most {MAX_URL_PATTERNS} URL pattern exceptions"
            ));
        }
        self.config.url_pattern_exceptions.push(pattern);
        Ok(())
    }

    pub(super) fn import_unique_url_pattern_exceptions(
        &mut self,
        patterns: Vec<String>,
    ) -> (usize, usize) {
        if !self.can_add_url_pattern_exceptions() {
            return (0, 0);
        }
        let mut added = 0;
        let mut dropped = 0;
        for pattern in patterns {
            if self
                .config
                .url_pattern_exceptions
                .iter()
                .any(|p| p == &pattern)
            {
                continue;
            }
            if self.config.url_pattern_exceptions.len() < MAX_URL_PATTERNS {
                self.config.url_pattern_exceptions.push(pattern);
                added += 1;
            } else {
                dropped += 1;
            }
        }
        (added, dropped)
    }
}

#[cfg(test)]
mod tests;

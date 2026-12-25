//! Unsaved block edits and the editor's local rules for existing locks.

use std::collections::HashSet;

use deepwork_core::lists;
use deepwork_core::model::{
    AppMode, BlockConfig, MAX_APPS, MAX_URL_PATTERNS, MAX_WEBSITES, MAX_WINDOW_TITLES, WebsiteMode,
    is_custom_list_id, is_path_or_wildcard_rule, normalize_app_rule, normalize_schedule,
    normalize_url_pattern_rule, normalize_website_rule, normalize_window_title,
    split_schedule_ranges, subtract_schedule, website_rule_has_wildcard, website_rule_host,
};

/// What a block has a list of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rules {
    Sites,
    Exceptions,
    UrlPatterns,
    UrlPatternExceptions,
    Apps,
    WindowTitles,
}

/// The list of `$kind` in `$config`, or what can change it with `mut`.
macro_rules! rules_of {
    ($config:expr, $kind:expr $(, $mut:tt)?) => {
        match $kind {
            Rules::Sites => &$($mut)? $config.websites,
            Rules::Exceptions => &$($mut)? $config.website_exceptions,
            Rules::UrlPatterns => &$($mut)? $config.url_patterns,
            Rules::UrlPatternExceptions => &$($mut)? $config.url_pattern_exceptions,
            Rules::Apps => &$($mut)? $config.apps,
            Rules::WindowTitles => &$($mut)? $config.window_titles,
        }
    };
}

impl Rules {
    pub(super) const ALL: [Self; 6] = [
        Self::Sites,
        Self::Exceptions,
        Self::UrlPatterns,
        Self::UrlPatternExceptions,
        Self::Apps,
        Self::WindowTitles,
    ];

    /// What one and several of them are called.
    pub(super) const fn nouns(self) -> [&'static str; 2] {
        match self {
            Self::Sites => ["website", "websites"],
            Self::Exceptions => ["website exception", "website exceptions"],
            Self::UrlPatterns => ["URL pattern", "URL patterns"],
            Self::UrlPatternExceptions => ["URL pattern exception", "URL pattern exceptions"],
            Self::Apps => ["app", "apps"],
            Self::WindowTitles => ["window title", "window titles"],
        }
    }

    const fn max(self) -> usize {
        match self {
            Self::Sites | Self::Exceptions => MAX_WEBSITES,
            Self::UrlPatterns | Self::UrlPatternExceptions => MAX_URL_PATTERNS,
            Self::Apps => MAX_APPS,
            Self::WindowTitles => MAX_WINDOW_TITLES,
        }
    }

    /// The same for rules that mean the same.
    pub(super) fn key(self, rule: &str) -> String {
        match self {
            Self::Apps | Self::WindowTitles => rule.to_lowercase(),
            _ => rule.into(),
        }
    }

    /// Whether only what's on the list is allowed.
    fn is_allow_only(self, config: &BlockConfig) -> bool {
        match self {
            Self::Sites => config.website_mode == WebsiteMode::Allow,
            Self::Apps => config.app_mode == AppMode::Allow,
            _ => false,
        }
    }
}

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

pub(super) struct BlockDraft {
    pub(super) original: BlockConfig,
    pub(super) config: BlockConfig,
    pub(super) locked: bool,
    /// The websites and the apps of the other mode, and what was typed there.
    others: [(Vec<String>, String); 2],
}

impl BlockDraft {
    #[cfg(test)]
    pub(super) fn new(config: BlockConfig, locked: bool) -> Self {
        Self::from_baseline(config.clone(), config, locked)
    }

    pub(super) fn from_baseline(original: BlockConfig, config: BlockConfig, locked: bool) -> Self {
        Self {
            original,
            config,
            locked,
            others: Default::default(),
        }
    }

    pub(super) fn is_dirty(&self) -> bool {
        self.config != self.original
    }

    pub(super) fn has_removable_schedule_ranges(&self) -> bool {
        let current = normalize_schedule(&self.config.schedule);
        let is_fixed = || current == normalize_schedule(&self.original.schedule);
        !current.is_empty() && !(self.schedule_locked() && is_fixed())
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
        Ok(self.set_schedule([self.config.schedule.clone(), added].concat()))
    }

    pub(super) fn remove_schedule_range(&mut self, range: [u32; 2]) -> Vec<[u32; 2]> {
        let reduced = subtract_schedule(&self.config.schedule, &[range]);
        self.set_schedule(reduced)
    }

    pub(super) fn range_lock_state(&self, range: [u32; 2]) -> RangeLockState {
        if !self.schedule_locked() || range[1] <= range[0] {
            return RangeLockState::Unlocked;
        }
        let fixed = normalize_schedule(&self.original.schedule);
        let covered = fixed.iter().map(|&[start, end]| {
            let (start, end) = (start.max(range[0]), end.min(range[1]));
            end.saturating_sub(start)
        });
        match covered.sum() {
            0 => RangeLockState::Unlocked,
            covered if covered == range[1] - range[0] => RangeLockState::Locked,
            _ => RangeLockState::PartiallyLocked,
        }
    }

    pub(super) fn rules(&self, kind: Rules) -> &Vec<String> {
        rules_of!(self.config, kind)
    }

    pub(super) fn is_allow_only(&self, kind: Rules) -> bool {
        kind.is_allow_only(&self.config)
    }

    /// Whether the block was stricter with more of these rules.
    fn restricts(&self, kind: Rules) -> bool {
        !matches!(kind, Rules::Exceptions | Rules::UrlPatternExceptions)
            && !kind.is_allow_only(&self.original)
    }

    pub(super) fn can_add(&self, kind: Rules) -> bool {
        !self.locked || self.restricts(kind)
    }

    /// The rules that a lock keeps.
    pub(super) fn fixed(&self, kind: Rules) -> &[String] {
        if self.locked && self.restricts(kind) {
            rules_of!(self.original, kind)
        } else {
            &[]
        }
    }

    /// The [`Rules::key`]s of the rules that a lock keeps.
    pub(super) fn fixed_keys(&self, kind: Rules) -> HashSet<String> {
        let fixed = self.fixed(kind).iter();
        fixed.map(|rule| kind.key(rule)).collect()
    }

    /// Adds the rules in `input`, or none if one of them is wrong.
    pub(super) fn add(&mut self, kind: Rules, input: &str) -> Result<(), String> {
        if matches!(kind, Rules::Sites | Rules::Exceptions) {
            let separates = |c: char| c.is_whitespace() || c == ',' || c == ';';
            self.add_all(kind, input.split(separates).filter(|s| !s.is_empty()))
        } else {
            self.add_all(kind, [input])
        }
    }

    pub(super) fn add_all<'a>(
        &mut self,
        kind: Rules,
        rules: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), String> {
        let [_, what] = kind.nouns();
        if !self.can_add(kind) {
            let allowed = if self.is_allow_only(kind) {
                "allowed "
            } else {
                ""
            };
            return Err(format!(
                "You can't add {allowed}{what} while this block is locked."
            ));
        }
        let normalize = |rule| match kind {
            Rules::Sites | Rules::Exceptions => normalize_website_rule(rule),
            Rules::UrlPatterns | Rules::UrlPatternExceptions => normalize_url_pattern_rule(rule),
            Rules::Apps => normalize_app_rule(rule, self.config.app_mode),
            Rules::WindowTitles => normalize_window_title(rule),
        };
        let rules: Result<_, _> = rules.into_iter().map(normalize).collect();
        let new = self.unknown(kind, rules.map_err(|e| e.0)?);
        let max = kind.max();
        if !new.is_empty() && self.rules(kind).len() + new.len() > max {
            return Err(format!("A block can hold at most {max} {what}"));
        }
        rules_of!(self.config, kind, mut).extend(new);
        Ok(())
    }

    /// Adds as many of these normalized rules as fit, if that's allowed.
    /// Returns how many were added and how many had no room.
    pub(super) fn import(&mut self, kind: Rules, rules: Vec<String>) -> (usize, usize) {
        if !self.can_add(kind) {
            return (0, 0);
        }
        let new = self.unknown(kind, rules);
        let list = rules_of!(self.config, kind, mut);
        let (count, room) = (new.len(), kind.max().saturating_sub(list.len()));
        list.extend(new.into_iter().take(room));
        (count.min(room), count.saturating_sub(room))
    }

    /// Those of `rules` that aren't on the list, each of them once.
    fn unknown(&self, kind: Rules, mut rules: Vec<String>) -> Vec<String> {
        let known = self.rules(kind).iter().map(|rule| kind.key(rule));
        let mut known: HashSet<_> = known.collect();
        rules.retain(|rule| known.insert(kind.key(rule)));
        rules
    }

    /// Removes those of `rules` that a lock doesn't keep, and returns them.
    pub(super) fn remove(&mut self, kind: Rules, rules: &[String]) -> Vec<String> {
        let mut list = std::mem::take(rules_of!(self.config, kind, mut));
        let keys: Vec<_> = rules.iter().map(|rule| kind.key(rule)).collect();
        let fixed = self.fixed_keys(kind);
        let goes = |rule: &mut String| {
            let key = kind.key(rule);
            keys.contains(&key) && !fixed.contains(&key)
        };
        let removed = list.extract_if(.., goes).collect();
        *rules_of!(self.config, kind, mut) = list;
        removed
    }

    pub(super) fn clear_sites(&mut self) {
        if self.fixed(Rules::Sites).is_empty() {
            self.config.websites.clear();
        }
    }

    /// Changes between a list of what's blocked and one of what's allowed,
    /// which each have their rules and `typed` text. Returns whether it did.
    pub(super) fn set_allow_only(&mut self, kind: Rules, on: bool, typed: &mut String) -> bool {
        if self.locked || self.is_allow_only(kind) == on {
            return false;
        }
        if kind == Rules::Apps {
            self.config.app_mode = if on { AppMode::Allow } else { AppMode::Block };
        } else {
            self.config.website_mode = if on {
                WebsiteMode::Allow
            } else {
                WebsiteMode::Block
            };
        }
        let (rules, text) = &mut self.others[usize::from(kind == Rules::Apps)];
        std::mem::swap(rules_of!(self.config, kind, mut), rules);
        std::mem::swap(typed, text);
        true
    }

    pub(super) fn should_show_exceptions(&self) -> bool {
        let has_websites = |id: &String| {
            is_custom_list_id(id) || lists::get(id).is_some_and(|list| !list.websites.is_empty())
        };
        !self.is_allow_only(Rules::Sites)
            && (!self.config.website_exceptions.is_empty()
                || self.config.lists.iter().any(has_websites))
    }

    /// The websites with an exception for one of their paths, which only
    /// browsers can make. Has their parent domains, too.
    pub(super) fn sites_with_path_exceptions(&self) -> HashSet<&str> {
        let mut sites = HashSet::new();
        if !self.is_allow_only(Rules::Sites) {
            let exceptions = self.config.website_exceptions.iter();
            for exception in exceptions.filter(|rule| is_path_or_wildcard_rule(rule)) {
                let mut host = Some(website_rule_host(exception));
                while let Some(site) = host {
                    sites.insert(site);
                    host = site.split_once('.').map(|(_, parent)| parent);
                }
            }
        }
        sites
    }

    /// Whether some websites or exceptions work only in browsers.
    pub(super) fn has_browser_only_rules(&self) -> bool {
        let has_path = |rules: &[String]| rules.iter().any(|rule| is_path_or_wildcard_rule(rule));
        has_path(&self.config.websites)
            || !self.is_allow_only(Rules::Sites) && has_path(&self.config.website_exceptions)
    }
}

/// Why browsers must block `site` instead of the hosts file and the filter for
/// connections, if so. `with_exceptions` comes from
/// [`BlockDraft::sites_with_path_exceptions`].
pub(super) fn why_browser_only(
    site: &str,
    with_exceptions: &HashSet<&str>,
) -> Option<&'static str> {
    if is_path_or_wildcard_rule(site) {
        Some(if website_rule_has_wildcard(site) {
            "Wildcard URL rule — enforced in supported browsers only"
        } else {
            "URL path rule — enforced in supported browsers only"
        })
    } else {
        with_exceptions
            .contains(site)
            .then_some("Has a path exception — enforced in supported browsers only")
    }
}

#[cfg(test)]
mod tests;
